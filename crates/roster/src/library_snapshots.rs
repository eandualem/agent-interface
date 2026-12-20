//! Shared Skill and Policy snapshots retained through one verified connection.
//! Provider paths are display metadata, never local filesystem authority.

use crate::profiles::{Connection, Identity};
use serde::Deserialize;
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

/// The two provider-observed shared stores.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A shared Skill's SKILL.md snapshot.
    Skill,
    /// A shared Policy's instruction snapshot.
    Policy,
}
impl Kind {
    fn route(self) -> &'static str {
        match self {
            Self::Skill => "/api/skills",
            Self::Policy => "/api/policies",
        }
    }
}

/// Fixed failures; provider prose and credentials are never returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The original connection failed or refused its binding.
    Connection(crate::profiles::Error),
    /// The provider does not offer this artifact or endpoint.
    Missing,
    /// The response violated the bounded snapshot contract.
    Invalid,
    /// The request is no longer wanted.
    Cancelled,
}

/// A listed source. Its path is only a label; an unreadable source may have no ID.
#[derive(Clone)]
pub struct Entry {
    /// The provider's display name.
    pub name: String,
    /// Display-only source path, or the name when the provider keeps the
    /// source without a file.
    pub path: String,
    /// Captured stable identity, when the provider has observed readable content.
    pub artifact: Option<Artifact>,
    /// Immutable revision observed with this policy's catalog metadata.
    pub latest_revision_id: Option<String>,
    /// Whom a policy is given to, each a scope word; none for a skill.
    pub scopes: Vec<String>,
    /// Whether a policy's text is the provider's own default.
    pub built_in: bool,
    /// Whether the provider ships a default policy of this name.
    pub has_default: bool,
}

/// A stable artifact and its original connection, captured during catalog read.
/// No path lookup or current selection is consulted when it is opened later.
#[derive(Clone)]
pub struct Artifact {
    connection: Connection,
    kind: Kind,
    id: String,
}
impl Artifact {
    /// Retain a stable ID already supplied by a catalog on this connection.
    /// The caller must capture the ID with its displayed row, never resolve a
    /// provider path later. This does not perform a request or verify existence.
    pub fn from_catalog(connection: Connection, kind: Kind, id: String) -> Result<Self, Error> {
        if !token(&id) {
            return Err(Error::Invalid);
        }
        Ok(Self {
            connection,
            kind,
            id,
        })
    }
    /// Stable artifact ID for discussion targets on this same connection.
    pub fn id(&self) -> &str {
        &self.id
    }
    /// The store containing this artifact.
    pub fn kind(&self) -> Kind {
        self.kind
    }
    /// Full authenticated origin retained by this artifact.
    pub fn identity(&self) -> &Identity {
        self.connection.identity()
    }
    /// Original connection for related discussions; it is never replaced.
    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    /// Read the latest observed version and then that exact immutable snapshot.
    /// Call on an I/O worker. Later edits cannot change the selected revision.
    pub fn latest(&self, live: &dyn Fn() -> bool) -> Result<Snapshot, Error> {
        #[derive(Deserialize)]
        struct Versions {
            items: Vec<Box<RawValue>>,
        }
        #[derive(Deserialize)]
        struct Version {
            revision_id: String,
        }
        let route = format!("{}/{}/versions", self.kind.route(), self.id);
        let versions: Versions = read(&self.connection, &(route.clone() + "?limit=1"), live)?;
        if versions.items.len() != 1 {
            return Err(Error::Invalid);
        }
        let version: Version = object(versions.items[0].get().as_bytes())?;
        self.snapshot(&version.revision_id, live)
    }

    /// Read a specific immutable revision on this artifact's original connection.
    pub fn snapshot(&self, revision: &str, live: &dyn Fn() -> bool) -> Result<Snapshot, Error> {
        if !revision_id(revision) {
            return Err(Error::Invalid);
        }
        #[derive(Deserialize)]
        struct Body {
            revision_id: String,
            label: String,
            created_at: String,
            sha256: Box<RawValue>,
            content: Box<RawValue>,
        }
        let route = format!("{}/{}/versions/{revision}", self.kind.route(), self.id);
        let body: Body = read(&self.connection, &route, live)?;
        if body.revision_id != revision {
            return Err(Error::Invalid);
        }
        let content: Option<String> =
            serde_json::from_str(body.content.get()).map_err(|_| Error::Invalid)?;
        let digest: Option<String> =
            serde_json::from_str(body.sha256.get()).map_err(|_| Error::Invalid)?;
        match (&content, &digest) {
            (Some(content), Some(digest))
                if *digest == format!("{:x}", Sha256::digest(content.as_bytes())) => {}
            (None, None) => {}
            _ => return Err(Error::Invalid),
        }
        Ok(Snapshot {
            artifact: self.clone(),
            revision_id: body.revision_id,
            label: body.label,
            created_at: body.created_at,
            content,
        })
    }

    /// Read one page of policy revisions, newest first, with Core's exclusive cursor.
    pub fn policy_versions(
        &self,
        before: Option<i64>,
        live: &dyn Fn() -> bool,
    ) -> Result<Versions, Error> {
        #[derive(Deserialize)]
        struct Page {
            items: Vec<Box<RawValue>>,
            has_more: bool,
            next_before_id: Option<i64>,
        }
        if self.kind != Kind::Policy || before.is_some_and(|id| id <= 0) {
            return Err(Error::Invalid);
        }
        const LIMIT: usize = 25;
        let mut route = format!("{}/{}/versions?limit={LIMIT}", self.kind.route(), self.id);
        if let Some(id) = before {
            route.push_str(&format!("&before={id}"));
        }
        let page: Page = read(&self.connection, &route, live)?;
        if page.items.len() > LIMIT {
            return Err(Error::Invalid);
        }
        let mut items = Vec::with_capacity(page.items.len());
        let mut cursor = before;
        for raw in page.items {
            let version: Version = object(raw.get().as_bytes())?;
            let id = version
                .revision_id
                .parse::<i64>()
                .map_err(|_| Error::Invalid)?;
            if !revision_id(&version.revision_id) || cursor.is_some_and(|last| id >= last) {
                return Err(Error::Invalid);
            }
            cursor = Some(id);
            items.push(version);
        }
        if page.has_more && (items.is_empty() || page.next_before_id != cursor) {
            return Err(Error::Invalid);
        }
        Ok(Versions {
            items,
            before: page.has_more.then_some(cursor).flatten(),
        })
    }
}

/// One bounded history page.
pub struct Versions {
    /// Revisions on the requested artifact.
    pub items: Vec<Version>,
    /// Exclusive cursor for older versions, if any.
    pub before: Option<i64>,
}

/// Provider metadata for one historical policy snapshot.
#[derive(Deserialize)]
pub struct Version {
    /// Stable revision to request.
    pub revision_id: String,
    /// Provider display label.
    pub label: String,
    /// Provider timestamp.
    pub created_at: String,
    /// Who made the change, when recorded.
    pub changed_by: Option<String>,
}

/// Metadata returned by Core for a policy after a write.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Policy {
    artifact_id: String,
    /// The exact revision to read back.
    pub latest_revision_id: String,
    /// Whether the current text is Core's own.
    pub built_in: bool,
    /// Whether this policy can be restored.
    pub has_default: bool,
}

/// Why a policy edit was not confirmed.
#[derive(Debug, PartialEq, Eq)]
pub enum SaveError {
    /// Core rejected the displayed revision.
    Conflict(Option<String>),
    /// A definite refusal, including binding failures.
    Refused(crate::profiles::access::Failure),
    /// The write may have taken effect.
    Unknown,
}

impl Artifact {
    /// Replace only the policy revision the person edited.
    pub fn save_policy(&self, text: &str, replaces: &str) -> Result<Policy, SaveError> {
        use crate::profiles::{Error as ConnectionError, access};
        if self.kind != Kind::Policy || !revision_id(replaces) {
            return Err(SaveError::Refused(ConnectionError::Invalid.into()));
        }
        let route = format!("{}/{}", self.kind.route(), self.id);
        let body = serde_json::json!({ "text": text, "replaces": replaces }).to_string();
        let response = self
            .connection
            .write("PUT", &route, Some(body.into_bytes()), None)
            .map_err(|error| match error {
                ConnectionError::BindingMismatch | ConnectionError::BindingRequired => {
                    SaveError::Refused(error.into())
                }
                _ => SaveError::Unknown,
            })?;
        if !(200..300).contains(&response.status) {
            #[derive(Deserialize)]
            struct Body {
                detail: access::Refusal,
            }
            let reason = object::<Body>(&response.body).ok().map(|body| body.detail);
            return Err(match (response.status, reason) {
                (_, Some(reason))
                    if matches!(reason.code.as_str(), "outcome_unknown" | "internal") =>
                {
                    SaveError::Unknown
                }
                (409, reason) => SaveError::Conflict(reason.map(|r| r.message)),
                (400..=499, Some(reason)) => SaveError::Refused(access::Failure::Refused(reason)),
                (400..=499, None) => {
                    SaveError::Refused(ConnectionError::Refused(response.status).into())
                }
                _ => SaveError::Unknown,
            });
        }
        let policy: Policy = object(&response.body).map_err(|_| SaveError::Unknown)?;
        if policy.artifact_id != self.id || !revision_id(&policy.latest_revision_id) {
            return Err(SaveError::Unknown);
        }
        Ok(policy)
    }
}

/// What deleting a policy did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Deleted {
    /// A policy of the owner's own left the library; its past versions stay
    /// readable.
    Retired,
    /// An edited built-in policy has Core's default text again: this
    /// text.
    Restored(Policy, String),
}

impl Artifact {
    /// Delete this policy: one of the owner's own leaves the library, and a
    /// built-in one the owner edited gets Core's default text back.
    /// Core refuses a built-in one already at its default. Runs on an
    /// I/O worker.
    pub fn delete_policy(&self) -> Result<Deleted, crate::profiles::access::Failure> {
        #[derive(Deserialize)]
        struct Restored {
            policy: Policy,
            text: String,
        }
        if self.kind != Kind::Policy {
            return Err(crate::profiles::Error::Invalid.into());
        }
        let route = format!("{}/{}", self.kind.route(), self.id);
        let response = self.connection.write("DELETE", &route, None, None)?;
        crate::profiles::access::refusal(&response)?;
        // A retired policy is answered with JSON null, a restored one with
        // the policy and its text; any other answer is not one of them.
        if response.body.trim_ascii() == b"null" {
            return Ok(Deleted::Retired);
        }
        object::<Restored>(&response.body)
            .and_then(|restored| {
                let policy = restored.policy;
                if policy.artifact_id != self.id
                    || !revision_id(&policy.latest_revision_id)
                    || !policy.built_in
                {
                    return Err(Error::Invalid);
                }
                Ok(Deleted::Restored(policy, restored.text))
            })
            .map_err(|_| {
                crate::profiles::access::Failure::Refused(crate::profiles::access::Refusal {
                    code: "outcome_unknown".into(),
                    message: "Agent Interface Core answered in a way this version can't read, so \
                              the policy may have changed."
                        .into(),
                    reason: None,
                    capability: None,
                    reasons: Vec::new(),
                })
            })
    }
}

/// The exact provider snapshot, with its immutable artifact origin.
#[derive(Clone)]
pub struct Snapshot {
    /// Original artifact for discussion and subsequent reads.
    pub artifact: Artifact,
    /// The exact revision that supplied this content.
    pub revision_id: String,
    /// Provider display label for the revision.
    pub label: String,
    /// Provider observation timestamp.
    pub created_at: String,
    /// Snapshot text; absent for an observed missing source.
    pub content: Option<String>,
}

/// List shared sources on the supplied connection. Each returned artifact owns
/// that connection, so a retained row cannot be redirected by selection changes.
/// This deliberately excludes repository and runtime-local skill files.
pub fn list(
    connection: &Connection,
    kind: Kind,
    live: &dyn Fn() -> bool,
) -> Result<Vec<Entry>, Error> {
    #[derive(Deserialize)]
    struct Listing {
        items: Vec<Box<RawValue>>,
    }
    #[derive(Deserialize)]
    struct Row {
        name: String,
        #[serde(default)]
        path: Option<String>,
        artifact_id: Option<String>,
        latest_revision_id: Option<String>,
        #[serde(default)]
        scopes: Vec<String>,
        #[serde(default)]
        built_in: bool,
        #[serde(default)]
        has_default: bool,
    }
    let listing: Listing = read(connection, kind.route(), live)?;
    if listing.items.len() > 4096 {
        return Err(Error::Invalid);
    }
    let mut ids = std::collections::BTreeSet::new();
    listing
        .items
        .into_iter()
        .map(|raw| {
            let row: Row = object(raw.get().as_bytes())?;
            if row.name.is_empty() || row.path.as_deref() == Some("") {
                return Err(Error::Invalid);
            }
            let artifact = match row.artifact_id {
                Some(id) => {
                    if !token(&id) || !ids.insert(id.clone()) {
                        return Err(Error::Invalid);
                    }
                    Some(Artifact {
                        connection: connection.clone(),
                        kind,
                        id,
                    })
                }
                None => None,
            };
            Ok(Entry {
                latest_revision_id: row
                    .latest_revision_id
                    .filter(|id| kind == Kind::Policy && artifact.is_some() && revision_id(id)),
                path: row.path.unwrap_or_else(|| row.name.clone()),
                name: row.name,
                artifact,
                scopes: row.scopes,
                built_in: row.built_in,
                has_default: row.has_default,
            })
        })
        .collect()
}

fn token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
fn revision_id(value: &str) -> bool {
    !value.starts_with('0')
        && value.len() <= 19
        && value.bytes().all(|b| b.is_ascii_digit())
        && value.parse::<i64>().is_ok_and(|n| n > 0)
}
fn read<T: serde::de::DeserializeOwned>(
    connection: &Connection,
    path: &str,
    live: &dyn Fn() -> bool,
) -> Result<T, Error> {
    if !live() {
        return Err(Error::Cancelled);
    }
    // A read nobody wants any more stops waiting, and is cancelled, not a
    // failure of the binding.
    let response = connection.read_while(
        path,
        crate::RESPONSE_LIMIT,
        std::time::Duration::from_secs(15),
        live,
    );
    if !live() {
        return Err(Error::Cancelled);
    }
    let response = response.map_err(Error::Connection)?;
    match response.status {
        200 => {}
        404 => return Err(Error::Missing),
        status => return Err(Error::Connection(crate::profiles::Error::Refused(status))),
    }
    object(&response.body)
}

fn object<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, Error> {
    // Object envelopes only: derived structs otherwise accept positional arrays.
    if body.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return Err(Error::Invalid);
    }
    serde_json::from_slice(body).map_err(|_| Error::Invalid)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    /// The service's own catalog fixture, copied byte for byte from its
    /// protocol crate: scopes and built-in text kept, and a policy that was
    /// never readable listed without an identity.
    #[test]
    fn the_services_policy_catalog_keeps_scopes_and_built_in_text() {
        use crate::transport::tests::{ok, serve_on, served_connection};
        let (directory, connection, listener) = served_connection();
        let body = include_str!("views/fixtures/policies.json");
        let fixture = serve_on(listener, Some(directory), ok(body), Duration::ZERO);
        let listed = super::list(&connection, super::Kind::Policy, &|| true).unwrap();
        assert!(fixture.join().unwrap().starts_with("GET /api/policies "));
        let read: Vec<(&str, Vec<&str>, bool, bool, bool)> = listed
            .iter()
            .map(|entry| {
                (
                    entry.name.as_str(),
                    entry.scopes.iter().map(String::as_str).collect(),
                    entry.built_in,
                    entry.has_default,
                    entry.artifact.is_some(),
                )
            })
            .collect();
        assert_eq!(
            read,
            [
                (
                    "review-practice",
                    vec!["role:main", "web"],
                    false,
                    false,
                    true
                ),
                (
                    "working-with-requests",
                    vec!["persistent"],
                    true,
                    true,
                    true
                ),
                ("unread-policy", vec![], false, false, false),
            ]
        );
    }
}
