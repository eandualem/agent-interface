//! Captured skill/policy metadata and provider-owned immutable snapshot reads.

use agent_interface_roster::{
    library_snapshots::{Artifact, Error, Kind, Policy, Snapshot},
    profiles::{Connection, Error as ProfileError},
    views::{Data, Skill, Source},
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub(super) enum Metadata {
    Policy(Source),
    Skill(Option<Skill>),
}

pub(super) struct Open {
    metadata: Metadata,
    pub candidates: Arc<[String]>,
    pub artifact: Option<Artifact>,
    pub snapshot: Option<Snapshot>,
    live: Arc<AtomicBool>,
}

impl Open {
    fn new(
        metadata: Metadata,
        connection: &Connection,
        artifact_id: Option<&str>,
        candidates: Arc<[String]>,
    ) -> Self {
        let kind = match &metadata {
            Metadata::Policy(_) => Kind::Policy,
            Metadata::Skill(_) => Kind::Skill,
        };
        let artifact = artifact_id
            .and_then(|id| Artifact::from_catalog(connection.clone(), kind, id.to_owned()).ok());
        Self {
            metadata,
            candidates,
            artifact,
            snapshot: None,
            live: Arc::new(AtomicBool::new(true)),
        }
    }

    pub fn capture_policy(
        connection: &Connection,
        source: Source,
        candidates: Arc<[String]>,
    ) -> Self {
        let artifact_id = source.artifact_id.clone();
        Self::new(
            Metadata::Policy(source),
            connection,
            artifact_id.as_deref(),
            candidates,
        )
    }

    pub fn capture_skill(connection: &Connection, record: Option<&Skill>, team: &[String]) -> Self {
        let record = record.cloned();
        let mut candidates = record
            .as_ref()
            .map(|record| record.reaches.clone())
            .unwrap_or_default();
        for name in team {
            if !candidates.contains(name) {
                candidates.push(name.clone());
            }
        }
        let artifact_id = record
            .as_ref()
            .and_then(|record| record.artifact_id.clone());
        Self::new(
            Metadata::Skill(record),
            connection,
            artifact_id.as_deref(),
            candidates.into(),
        )
    }

    pub fn kind(&self) -> Kind {
        match &self.metadata {
            Metadata::Policy(_) => Kind::Policy,
            Metadata::Skill(_) => Kind::Skill,
        }
    }

    pub fn policy(&self) -> Option<&Source> {
        match &self.metadata {
            Metadata::Policy(source) => Some(source),
            Metadata::Skill(_) => None,
        }
    }

    /// A reopen uses the last catalog even while a refresh is pending or
    /// unavailable. Update the captured row and its catalog counterpart together.
    fn policy_revision(
        &mut self,
        data: &mut Option<Data>,
        revision: Option<String>,
        built_in: bool,
        has_default: bool,
    ) {
        let Metadata::Policy(source) = &mut self.metadata else {
            return;
        };
        source.built_in = built_in;
        source.has_default = has_default;
        source.latest_revision_id = revision;
        if let Some(Data::Policies(library)) = data
            && let Some(artifact) = &self.artifact
            && let Some(row) = library
                .categories
                .iter_mut()
                .flat_map(|category| &mut category.sources)
                .chain(&mut library.unassigned)
                .find(|row| row.artifact_id.as_deref() == Some(artifact.id()))
        {
            row.built_in = built_in;
            row.has_default = has_default;
            row.latest_revision_id
                .clone_from(&source.latest_revision_id);
        }
    }

    /// Invalidate the previous discussion and outstanding reads after a write.
    pub fn policy_changed(&mut self, policy: &Policy, data: &mut Option<Data>) {
        self.policy_revision(
            data,
            Some(policy.latest_revision_id.clone()),
            policy.built_in,
            policy.has_default,
        );
        self.snapshot = None;
        self.live.store(false, Ordering::Release);
        self.live = Arc::new(AtomicBool::new(true));
    }

    /// A read after a conflict or unconfirmed write found the current text.
    pub fn reconciled(
        &mut self,
        row: agent_interface_roster::library_snapshots::Entry,
        snapshot: Snapshot,
        data: &mut Option<Data>,
    ) {
        self.policy_revision(data, row.latest_revision_id, row.built_in, row.has_default);
        self.snapshot = Some(snapshot);
    }

    pub fn skill(&self) -> Option<&Skill> {
        match &self.metadata {
            Metadata::Skill(record) => record.as_ref(),
            Metadata::Policy(_) => None,
        }
    }

    pub fn ticket(&self) -> Arc<AtomicBool> {
        self.live.clone()
    }

    pub fn accepts(&self, ticket: &Arc<AtomicBool>) -> bool {
        Arc::ptr_eq(&self.live, ticket) && ticket.load(Ordering::Acquire)
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        self.live.store(false, Ordering::Release);
    }
}

pub(super) fn missing_snapshot(kind: Kind) -> &'static str {
    match kind {
        Kind::Policy => "This policy has no provider snapshot available.",
        Kind::Skill => "This skill has no provider snapshot available.",
    }
}

pub(super) fn missing_source(kind: Kind) -> &'static str {
    match kind {
        Kind::Policy => "This policy's source is unavailable.",
        Kind::Skill => "This skill's source is unavailable.",
    }
}

pub(super) fn read(
    kind: Kind,
    artifact: Option<Artifact>,
    revision: Option<&str>,
    live: &AtomicBool,
) -> Result<Snapshot, &'static str> {
    let artifact = artifact.ok_or_else(|| missing_snapshot(kind))?;
    let wanted = || live.load(Ordering::Acquire);
    match revision {
        Some(id) => artifact.snapshot(id, &wanted),
        None => artifact.latest(&wanted),
    }
    .map_err(|error| match error {
        Error::Connection(ProfileError::BindingRequired | ProfileError::BindingMismatch) => {
            "The original profile binding was refused. Reconnect to that profile."
        }
        _ => match kind {
            Kind::Policy => "The policy snapshot is unavailable from its original profile.",
            Kind::Skill => "The skill snapshot is unavailable from its original profile.",
        },
    })
}

pub(super) fn key(snapshot: &Snapshot) -> String {
    let kind = match snapshot.artifact.kind() {
        Kind::Policy => "policy",
        Kind::Skill => "skill",
    };
    format!(
        "{}\n{kind}\n{}\n{}",
        super::seen::origin_key(snapshot.artifact.identity()),
        snapshot.artifact.id(),
        snapshot.revision_id
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::roster::content::tests::{Reply, provider};
    use agent_interface_roster::views;
    use serde_json::json;
    use std::{sync::mpsc, time::Duration};

    fn fetch(
        connection: &Connection,
        request: views::Request,
    ) -> Result<views::Data, &'static str> {
        let (wake, updates) = mpsc::channel();
        let source = super::super::source::Source::start(
            connection,
            request.clone(),
            Duration::from_secs(3600),
            move || {
                let _ = wake.send(());
            },
        )
        .unwrap();
        updates.recv_timeout(Duration::from_secs(5)).unwrap();
        let (got, data) = source.take_update().unwrap();
        assert_eq!(got, request);
        data
    }

    fn policy_metadata() -> Vec<Reply> {
        vec![
            Reply::ok(
                "/api/agents",
                json!({"items":[{"name":"worker","configured":true}]}),
            ),
            Reply::ok(
                "/api/agents/worker/instructions",
                json!({"sources":[
                    {"name":"base","kind":"base","path":"/display/base","scope":"base","text":"provider base", "artifact_id":"forged"},
                    {"name":"original","kind":"policy","path":"/display/policy","scope":"all","text":"old preview", "artifact_id":"forged"}
                ]}),
            ),
            Reply::ok(
                "/api/policies",
                json!({"items":[{"name":"original","path":"/display/policy","artifact_id":"artifact-1","scopes":["all"]}]}),
            ),
            no_amendments(),
        ]
    }

    /// The amendments, read after the catalog: none.
    fn no_amendments() -> Reply {
        Reply::ok("/api/amendments", json!({"items":[],"total":0}))
    }

    fn policy_catalog(connection: &Connection) -> Result<views::PolicyLibrary, &'static str> {
        let views::Data::Policies(library) = fetch(connection, views::Request::Policies)? else {
            panic!("wrong data")
        };
        Ok(*library)
    }

    // The Rust service keeps policies without files: an instruction source
    // has a null path and a listed policy has none.
    #[test]
    fn missing_catalog_identity_never_uses_preview_or_local_policy_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("policy.md");
        std::fs::write(&path, "local secret").unwrap();
        let mut replies = policy_metadata();
        replies.truncate(replies.len() - 2);
        replies.push(Reply::ok(
            "/api/policies",
            json!({"items":[{"name":"original","path":"/display/policy","artifact_id":null,"scopes":["all"]}]}),
        ));
        replies.push(no_amendments());
        let (_dir, connection, server) = provider("a", replies);
        let library = policy_catalog(&connection).unwrap();
        assert!(library.categories[0].sources[0].artifact_id.is_none());
        assert!(library.categories[0].sources[0].text.is_none());
        let mut source = library.categories[0].sources[0].clone();
        source.path = path.to_string_lossy().as_ref().into();
        for id in [None, Some("../unsafe".into())] {
            source.artifact_id = id;
            let open =
                Open::capture_policy(&connection, source.clone(), library.members.clone().into());
            assert_eq!(
                read(Kind::Policy, open.artifact.clone(), None, &open.ticket()).err(),
                Some("This policy has no provider snapshot available.")
            );
        }
        let base =
            Open::capture_policy(&connection, library.base[0].clone(), library.members.into());
        assert!(base.artifact.is_none());
        assert_eq!(
            base.policy().unwrap().text.as_deref(),
            Some("provider base")
        );
        server.join().unwrap();
    }

    #[test]
    fn local_paths_missing_ids_and_binding_refusals_never_open_local_content() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("SKILL.md"), "local secret").unwrap();
        let (_fixture, connection, server) = provider(
            "a",
            vec![Reply {
                status: 409,
                replace: true,
                ..Reply::ok(
                    "/api/skills/artifact-1/versions?limit=1",
                    json!({"detail":{"code":"binding_mismatch"}}),
                )
            }],
        );
        let mut record = Skill {
            name: "skill".into(),
            path: dir.path().display().to_string(),
            ..Default::default()
        };
        for id in [None, Some("../unsafe".into())] {
            record.artifact_id = id;
            let open = Open::capture_skill(&connection, Some(&record), &[]);
            assert_eq!(
                read(Kind::Skill, open.artifact.clone(), None, &open.ticket()).err(),
                Some("This skill has no provider snapshot available.")
            );
        }
        record.artifact_id = Some("artifact-1".into());
        let open = Open::capture_skill(&connection, Some(&record), &[]);
        assert_eq!(
            read(Kind::Skill, open.artifact.clone(), None, &open.ticket()).err(),
            Some("The original profile binding was refused. Reconnect to that profile.")
        );
        server.join().unwrap();
    }
}
