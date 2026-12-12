//! Owner file transfers to the agent's current launch, over its profile socket.

use super::{AddError, Connection, Error, added, check_response, local};
use crate::views::encode;
use std::time::Duration;

/// Maximum raw file size the receiving service accepts.
pub const LIMIT: usize = 32 * 1024 * 1024;

#[derive(serde::Deserialize)]
struct Dropped {
    path: String,
    bytes: usize,
    media_type: String,
}

impl Connection {
    /// Keep the same body and request ID for one retry of a lost or busy
    /// exchange. Never retry for a terminal that has since closed.
    pub fn drop_file(
        &self,
        agent: &str,
        name: &str,
        bytes: Vec<u8>,
        media_type: &str,
        request_id: &str,
        live: impl Fn() -> bool,
    ) -> Result<String, AddError> {
        if bytes.len() > LIMIT {
            return Err(AddError::Refused("The file exceeds 32 MiB.".into()));
        }
        if !crate::valid_agent(agent)
            || name.is_empty()
            || name.contains('/')
            || request_id.len() != 32
            || !request_id
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(Error::Invalid.into());
        }
        let path = format!("/api/agents/{agent}/files?name={}", encode(name));
        let body = hyper::body::Bytes::from(bytes);
        let send = || {
            if !live() {
                return Err(Error::Unavailable);
            }
            let response = local::profile_upload(
                self.socket.to_str().ok_or(Error::Invalid)?,
                &path,
                &self.identity.profile_id,
                body.clone(),
                Some(request_id),
                media_type,
                crate::RESPONSE_LIMIT,
                Duration::from_secs(95),
            )
            .map_err(|_| Error::Unavailable)?;
            check_response(response, crate::RESPONSE_LIMIT)
        };
        let response = match send() {
            Err(Error::Unavailable)
            | Ok(local::Response {
                status: 503 | 504, ..
            }) => {
                std::thread::sleep(Duration::from_millis(250));
                send()?
            }
            result => result?,
        };
        added(&response)?;
        if response.status != 201 {
            return Err(Error::Invalid.into());
        }
        let file: Dropped = serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?;
        if file.bytes != body.len()
            || file.media_type.is_empty()
            || !file.path.starts_with('/')
            || file.path.chars().any(char::is_control)
        {
            return Err(Error::Invalid.into());
        }
        Ok(file.path)
    }
}
