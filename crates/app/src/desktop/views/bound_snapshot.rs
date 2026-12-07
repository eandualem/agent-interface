//! Captured skill/policy metadata and provider-owned immutable snapshot reads.

use agent_interface_roster::{
    library_snapshots::{Artifact, Error, Kind, Snapshot},
    profiles::{Connection, Error as ProfileError},
    views::{Skill, Source},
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
    live: &AtomicBool,
) -> Result<Snapshot, &'static str> {
    let artifact = artifact.ok_or_else(|| missing_snapshot(kind))?;
    artifact
        .latest(&|| live.load(Ordering::Acquire))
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
    use crate::roster::content::tests::{Reply, provider, provider_joined};
    use agent_interface_roster::views;
    use serde_json::json;
    use sha2::{Digest, Sha256};
    use std::{sync::mpsc, thread, time::Duration};

    fn version(text: &str) -> serde_json::Value {
        json!({"revision_id":"7","label":"version 7","created_at":"date","content":text,"sha256":format!("{:x}",Sha256::digest(text.as_bytes()))})
    }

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

    fn skill_metadata() -> Vec<Reply> {
        vec![
            Reply::ok(
                "/api/skills",
                json!({"items":[{"name":"original","path":"/display/only/skill", "artifact_id":"artifact-1","description":"original description","tags":[],"reaches":[]}]}),
            ),
            Reply::ok(
                "/api/agents",
                json!({"items":[{"name":"worker","configured":true}]}),
            ),
            Reply::ok("/api/skills/preview/worker", json!({})),
        ]
    }

    fn skill_catalog(connection: &Connection) -> (Skill, Vec<String>) {
        let views::Data::Skills(mut library) = fetch(connection, views::Request::Skills).unwrap()
        else {
            panic!("wrong data")
        };
        (
            library.store.items.remove(0),
            library
                .agents
                .iter()
                .map(|agent| agent.name.clone())
                .collect(),
        )
    }

    // The Rust service keeps policies without files: an instruction source
    // has a null path and a listed policy has none.
    #[test]
    fn policies_without_files_are_told_apart_by_name() {
        let (_dir, connection, server) = provider(
            "a",
            vec![
                Reply::ok(
                    "/api/agents",
                    json!({"items":[{"name":"worker","configured":true}]}),
                ),
                Reply::ok(
                    "/api/agents/worker/instructions",
                    json!({"sources":[
                        {"name":"base","kind":"base","path":null,"scope":"base","applied":true,"text":"base text"},
                        {"name":"first","kind":"policy","path":null,"scope":"all","applied":true,"text":"one"},
                        {"name":"second","kind":"policy","path":null,"scope":"all, web","applied":true,"text":"two"}
                    ]}),
                ),
                Reply::ok(
                    "/api/policies",
                    json!({"items":[
                        {"name":"first","built_in":false,"artifact_id":"artifact-1","status":"active","latest_revision_id":"3","scopes":["all"],"scopes_built_in":false},
                        {"name":"second","built_in":true,"artifact_id":"artifact-2","status":"active","latest_revision_id":"7","scopes":["all","web"],"scopes_built_in":true},
                        {"name":"third","built_in":false,"artifact_id":"artifact-3","status":"active","latest_revision_id":"9","scopes":[],"scopes_built_in":true}
                    ],"total":3}),
                ),
                Reply::ok(
                    "/api/amendments",
                    json!({"items":[{"name":"first","runtime":"claude","model":null,"built_in":true}],"total":1}),
                ),
            ],
        );
        let library = policy_catalog(&connection).unwrap();
        let names: Vec<_> = library.all().iter().map(|source| &*source.name).collect();
        // The catalog lists a policy no agent is given; no brief names it.
        // An amendment named like a policy stays apart from it.
        assert_eq!(names, ["first", "second", "first", "third", "base"]);
        let amendment = library.amendments[0].clone();
        assert_eq!(amendment.kind, views::SourceKind::Amendment);
        assert_eq!(amendment.file(), None);
        // It opens with no snapshot, and its text is read when it is opened.
        let open = Open::capture_policy(&connection, amendment, library.members.clone().into());
        assert!(open.artifact.is_none());
        assert_eq!(open.policy().unwrap().text, None);
        assert_eq!(&*library.unassigned[0].name, "third");
        assert_eq!(&*library.groups[1].sources[0].name, "second");
        assert!(library.groups[0].sources[1].built_in);
        assert!(!library.groups[0].sources[0].built_in);
        assert_eq!(
            library.groups[0].sources[0].artifact_id.as_deref(),
            Some("artifact-1")
        );
        assert_eq!(
            library.groups[0].sources[1].artifact_id.as_deref(),
            Some("artifact-2")
        );
        assert_eq!(&*library.groups[0].sources[1].scope, "all, web");
        server.join().unwrap();
    }

    #[test]
    fn native_policy_snapshot_keeps_catalog_identity_recipients_and_original_connection() {
        let (arrived, wait) = mpsc::channel();
        let (release, held) = mpsc::channel();
        let mut replies = policy_metadata();
        replies.push(Reply {
            delay: Some((arrived, held)),
            ..Reply::ok(
                "/api/policies/artifact-1/versions?limit=1",
                json!({"items":[{"revision_id":"7"}]}),
            )
        });
        replies.push(Reply::ok(
            "/api/policies/artifact-1/versions/7",
            version("A"),
        ));
        let (_dir, a, server_a) = provider("a", replies);
        let mut replies = policy_metadata();
        replies.push(Reply::ok(
            "/api/policies/artifact-1/versions?limit=1",
            json!({"items":[{"revision_id":"7"}]}),
        ));
        replies.push(Reply::ok(
            "/api/policies/artifact-1/versions/7",
            version("B"),
        ));
        let (_other, b, server_b) = provider("b", replies);
        let mut library = policy_catalog(&a).unwrap();
        assert_eq!(
            library.groups[0].sources[0].artifact_id.as_deref(),
            Some("artifact-1")
        );
        assert!(library.groups[0].sources[0].text.is_none());
        assert!(library.base[0].artifact_id.is_none());
        assert_eq!(library.base[0].text.as_deref(), Some("provider base"));
        let recipients: Arc<[String]> = library.members.clone().into();
        let open =
            Open::capture_policy(&a, library.groups[0].sources[0].clone(), recipients.clone());
        assert!(Arc::ptr_eq(&recipients, &open.candidates));
        library.groups[0].sources[0].name = "replacement".into();
        library.groups[0].sources[0].artifact_id = Some("replacement".into());
        library.members.clear();
        assert_eq!(open.policy().unwrap().name.as_ref(), "original");
        assert_eq!(open.candidates.as_ref(), ["worker"]);
        let ticket = open.ticket();
        let artifact = open.artifact.clone();
        let job = thread::spawn(move || read(Kind::Policy, artifact, &ticket).unwrap());
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        let other = policy_catalog(&b).unwrap();
        let other =
            Open::capture_policy(&b, other.groups[0].sources[0].clone(), other.members.into());
        let other = read(Kind::Policy, other.artifact.clone(), &other.ticket()).unwrap();
        release.send(()).unwrap();
        let snapshot = job.join().unwrap();
        assert_eq!(snapshot.content.as_deref(), Some("A"));
        assert_eq!(other.content.as_deref(), Some("B"));
        assert_ne!(key(&snapshot), key(&other));
        assert_eq!(snapshot.artifact.identity(), a.identity());
        assert_eq!(snapshot.artifact.kind(), Kind::Policy);
        assert_eq!(snapshot.revision_id, "7");
        server_a.join().unwrap();
        server_b.join().unwrap();
    }

    #[test]
    fn policy_catalog_binding_refusal_discards_instruction_previews() {
        let mut replies = policy_metadata();
        // No amendments are read once the catalog is refused.
        replies.truncate(replies.len() - 2);
        replies.push(Reply {
            status: 409,
            replace: true,
            ..Reply::ok(
                "/api/policies",
                json!({"detail":{"code":"binding_mismatch"}}),
            )
        });
        let (_dir, connection, server) = provider("a", replies);
        assert_eq!(
            policy_catalog(&connection).err(),
            Some("The original profile binding was refused. Reconnect to that profile.")
        );
        server.join().unwrap();
    }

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
        assert!(library.groups[0].sources[0].artifact_id.is_none());
        assert!(library.groups[0].sources[0].text.is_none());
        let mut source = library.groups[0].sources[0].clone();
        source.path = path.to_string_lossy().as_ref().into();
        for id in [None, Some("../unsafe".into())] {
            source.artifact_id = id;
            let open =
                Open::capture_policy(&connection, source.clone(), library.members.clone().into());
            assert_eq!(
                read(Kind::Policy, open.artifact.clone(), &open.ticket()).err(),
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
    fn closing_policy_reader_cancels_its_read_and_rejects_reopened_completion() {
        let (_dir, connection) = provider_joined("a");
        let assert_reopen = |kind: Kind, open: &dyn Fn() -> Open| {
            let first = open();
            let old = first.ticket();
            assert!(first.accepts(&old));
            drop(first);
            let next = open();
            assert!(!old.load(Ordering::Acquire));
            assert!(!next.accepts(&old));
            assert!(next.accepts(&next.ticket()));
            assert!(read(kind, next.artifact.clone(), &old).is_err());
        };
        let source = Source {
            artifact_id: Some("artifact-1".into()),
            path: "/same/path".into(),
            ..Default::default()
        };
        assert_reopen(Kind::Policy, &|| {
            Open::capture_policy(&connection, source.clone(), Arc::from([]))
        });
        let record = Skill {
            name: "skill".into(),
            path: "/same/path".into(),
            artifact_id: Some("artifact-1".into()),
            ..Default::default()
        };
        assert_reopen(Kind::Skill, &|| {
            Open::capture_skill(&connection, Some(&record), &[])
        });
    }

    #[test]
    fn native_skill_openings_keep_delayed_snapshot_and_discussion_origin() {
        let (arrived, wait) = mpsc::channel();
        let (release, held) = mpsc::channel();
        let mut replies = skill_metadata();
        replies.push(Reply {
            delay: Some((arrived, held)),
            ..Reply::ok(
                "/api/skills/artifact-1/versions?limit=1",
                json!({"items":[{"revision_id":"7"}]}),
            )
        });
        replies.push(Reply::ok("/api/skills/artifact-1/versions/7", version("A")));
        let (_dir, a, server_a) = provider("a", replies);
        let mut replies = skill_metadata();
        replies.push(Reply::ok(
            "/api/skills/artifact-1/versions?limit=1",
            json!({"items":[{"revision_id":"7"}]}),
        ));
        replies.push(Reply::ok("/api/skills/artifact-1/versions/7", version("B")));
        let (_other, b, server_b) = provider("b", replies);
        let (mut record, mut team) = skill_catalog(&a);
        let open = Open::capture_skill(&a, Some(&record), &team);
        assert!(record.reaches.is_empty());
        assert_eq!(open.candidates.as_ref(), ["worker"]);
        team.clear();
        assert_eq!(open.candidates.as_ref(), ["worker"]);
        record.name = "replacement".into();
        record.artifact_id = Some("replacement".into());
        assert_eq!(open.skill().unwrap().name, "original");
        assert_eq!(open.artifact.as_ref().unwrap().id(), "artifact-1");
        let ticket = open.ticket();
        let artifact = open.artifact.clone();
        let job = thread::spawn(move || read(Kind::Skill, artifact, &ticket).unwrap());
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        let (other_record, other_team) = skill_catalog(&b);
        let other = Open::capture_skill(&b, Some(&other_record), &other_team);
        let other_snapshot = read(Kind::Skill, other.artifact.clone(), &other.ticket()).unwrap();
        release.send(()).unwrap();
        let snapshot = job.join().unwrap();
        assert_eq!(snapshot.content.as_deref(), Some("A"));
        assert_eq!(other_snapshot.content.as_deref(), Some("B"));
        assert_ne!(key(&snapshot), key(&other_snapshot));
        assert_eq!(snapshot.revision_id, "7");
        assert_eq!(snapshot.artifact.identity(), a.identity());
        server_a.join().unwrap();
        server_b.join().unwrap();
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
                read(Kind::Skill, open.artifact.clone(), &open.ticket()).err(),
                Some("This skill has no provider snapshot available.")
            );
        }
        record.artifact_id = Some("artifact-1".into());
        let open = Open::capture_skill(&connection, Some(&record), &[]);
        assert_eq!(
            read(Kind::Skill, open.artifact.clone(), &open.ticket()).err(),
            Some("The original profile binding was refused. Reconnect to that profile.")
        );
        server.join().unwrap();
    }
}
