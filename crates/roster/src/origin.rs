//! Where a Document or Sheet came from, when it was not made here.
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::profiles::peers::Generation;

/// Where a Document or Sheet came from. Every revision of it carries the
/// same origin; one made here has none.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Origin {
    /// Kept from a share a connected profile sent.
    Share {
        /// The connection the share came over.
        connection: Generation,
        /// The share's ID within that connection.
        share_id: String,
        /// The connection's display name when the share was kept, or none:
        /// the other person's text, shown as plain text only.
        peer_name: Option<String>,
    },
    /// An origin this client does not know, or one out of form: shown as
    /// nothing.
    #[serde(other)]
    Unknown,
}

impl Origin {
    /// The share it was kept from, when it was.
    pub(crate) fn share(&self) -> Option<(&Generation, &str)> {
        match self {
            Self::Share {
                connection,
                share_id,
                ..
            } => Some((connection, share_id)),
            Self::Unknown => None,
        }
    }
}

/// Read an optional origin so that one out of form never makes its record
/// unreadable: it reads as [`Origin::Unknown`]. An empty peer name reads as
/// none.
pub(crate) fn lenient<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Origin>, D::Error> {
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value.map(|value| match serde_json::from_value(value) {
        Ok(Origin::Share {
            connection,
            share_id,
            peer_name,
        }) => Origin::Share {
            connection,
            share_id,
            peer_name: peer_name.filter(|name| !name.trim().is_empty()),
        },
        _ => Origin::Unknown,
    }))
}
