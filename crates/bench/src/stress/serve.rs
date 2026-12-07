//! The stress test's served profile: a stand-in for Agent Backbone that
//! answers the app's reads over a private Unix socket, so the app can list
//! and open the fixture's records without publishing anything anywhere.
//!
//! It speaks protocol 2 by default (or protocol 1 when `--protocol 1` is
//! passed), as the app's local transport expects: one HTTP/1.1
//! request per connection, JSON replies. Each route is a row of [`ROUTES`];
//! a read no route answers gets an empty page. Document bodies are
//! generated on request from their seed and size, so a hundred near-limit
//! Documents do not sit in memory.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::host::monotonic_ns;
use super::sheets::{self, Sheets};
use crate::document;
use crate::payload::Rng;

/// The profile's identities.
#[derive(Clone, Debug)]
pub struct Profile {
    /// 12 hexadecimal digits.
    pub id: String,
    /// 32 hexadecimal digits.
    pub instance: String,
    /// 16 hexadecimal digits.
    pub machine: String,
    /// The Backbone protocol version it reports: 1, or 2 since the app moved
    /// request IDs into a header.
    pub protocol: u32,
}

impl Profile {
    /// The `GET /api/profile` reply, and the core of the CLI's entry.
    pub fn served(&self) -> Value {
        json!({
            "protocol_version": self.protocol,
            "profile_id": self.id,
            "instance_id": self.instance,
            "machine": {"id": self.machine},
        })
    }

    /// The profile as `backbone profiles list --json` lists it.
    pub fn entry(&self, socket: &Path, tmux_socket: &Path) -> Value {
        let mut entry = self.served();
        let fields = entry.as_object_mut().expect("an object");
        fields.insert("state".into(), json!("serving"));
        fields.insert("display_name".into(), json!("Stress"));
        fields.insert("home".into(), json!(true));
        fields.insert("socket".into(), json!(socket));
        fields.insert("tmux_socket".into(), json!(tmux_socket));
        fields.insert("credential_reference".into(), json!({"type": "socket"}));
        entry
    }
}

/// One Document revision the profile serves.
#[derive(Clone, Debug)]
pub struct Revision {
    pub id: u64,
    pub seed: u64,
    pub bytes: usize,
    pub sha256: String,
    pub document_id: String,
}

impl Revision {
    fn metadata(&self) -> Value {
        json!({
            "id": self.id,
            "document_id": self.document_id,
            "author_id": AUTHOR_ID,
            "author_name": "stress",
            "agent_name": null,
            "title": format!("Stress document {}", self.id),
            "created_at": format!("2026-01-01T{:02}:{:02}:00Z", self.id / 60 % 24, self.id % 60),
            "content_bytes": self.bytes,
            "content_sha256": self.sha256,
            "supersedes_id": null,
            "superseded_by": null,
        })
    }
}

const AUTHOR_ID: &str = "a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0";

/// The most Documents a profile serves.
pub const MAX_DOCUMENTS: u64 = 1_000;

/// Synthetic roster, swarm, run, document and conversation parameters served
/// by the fixture profile.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Workload {
    pub doc_spec: document::Spec,
    pub agents: usize,
    pub swarms: usize,
    pub runs: usize,
    pub conversation_messages: usize,
    pub conversation_images: usize,
    pub sheets: sheets::Spec,
}

/// One HTTP reply produced by [`Served::respond_reply`].
#[derive(Clone, Debug)]
pub struct Reply {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

/// Everything the profile serves.
pub struct Served {
    pub profile: Profile,
    /// Newest, highest ID, first.
    pub revisions: Vec<Revision>,
    pub workload: Workload,
    /// Each agent's role, by index.
    roles: Vec<&'static str>,
    pub seed: u64,
    poll_tick: AtomicU64,
    pub sheets: Sheets,
}

/// A 32-digit hexadecimal identity derived from `n`.
fn identity(kind: u8, n: u64) -> String {
    format!("{:02x}{:030x}", kind, n)
}

impl Served {
    /// Serves `count` Documents of `bytes` bytes each, revision IDs 1 to
    /// `count`, each generated from `seed` plus its ID. Each is generated
    /// once here for its digest and then dropped.
    #[cfg(test)]
    pub fn new(
        profile: Profile,
        count: u64,
        bytes: usize,
        seed: u64,
        check: &dyn Fn() -> Result<(), String>,
    ) -> Result<Self, String> {
        Self::with_workload(profile, count, bytes, seed, Workload::default(), check)
    }

    /// Serves Documents up to [`document::SERVED_LIMIT`] (32 MiB) plus the
    /// configured synthetic agents, swarms, runs and conversation fixtures.
    pub fn with_workload(
        profile: Profile,
        count: u64,
        bytes: usize,
        seed: u64,
        workload: Workload,
        check: &dyn Fn() -> Result<(), String>,
    ) -> Result<Self, String> {
        if count > MAX_DOCUMENTS {
            return Err(format!("--documents: at most {MAX_DOCUMENTS}"));
        }
        if bytes > document::SERVED_LIMIT {
            return Err(format!(
                "--document-bytes: at most the stress fixture's limit, {}",
                document::SERVED_LIMIT
            ));
        }
        // Each swarm takes six agents of its own, so no agent is in two.
        if workload.swarms > workload.agents / SWARM_SPAN {
            return Err(format!(
                "--swarms: at most one for every {SWARM_SPAN} --agents"
            ));
        }
        // Every other message is the owner's, each with up to four images.
        if workload.conversation_images
            > workload
                .conversation_messages
                .div_ceil(2)
                .saturating_mul(OWNER_IMAGES)
        {
            return Err(format!(
                "--conversation-images: at most {OWNER_IMAGES} for each owner message, every other one of --conversation-messages"
            ));
        }
        workload.sheets.check()?;
        let workers = thread::available_parallelism().map_or(4, usize::from);
        let ids: Vec<u64> = (1..=count).collect();
        let mut revisions = Vec::new();
        let doc_spec = workload.doc_spec;
        // A batch at a time, checking between batches that the run may go on.
        for chunk in ids.chunks(workers.max(1)) {
            check()?;
            let made: Vec<Result<Revision, String>> = thread::scope(|scope| {
                let handles: Vec<_> = chunk
                    .iter()
                    .map(|&id| {
                        scope.spawn(move || {
                            let html = document::generate_with(seed + id, bytes, doc_spec)?;
                            Ok(Revision {
                                id,
                                seed: seed + id,
                                bytes,
                                sha256: hex(&Sha256::digest(html.as_bytes())),
                                document_id: identity(0xd0, id),
                            })
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|handle| {
                        handle
                            .join()
                            .unwrap_or_else(|_| Err("a generator panicked".into()))
                    })
                    .collect()
            });
            for revision in made {
                revisions.push(revision?);
            }
        }
        revisions.sort_by_key(|revision| std::cmp::Reverse(revision.id));
        let roles = roles(&workload);
        Ok(Self {
            profile,
            revisions,
            workload,
            roles,
            seed,
            poll_tick: AtomicU64::new(0),
            sheets: Sheets::new(workload.sheets),
        })
    }

    /// The reply to `method target`: status and body bytes.
    #[cfg(test)]
    pub fn respond(&self, method: &str, target: &str) -> (u16, Vec<u8>) {
        let reply = self.respond_reply(method, target);
        (reply.status, reply.body)
    }

    /// The reply to `method target`: status, `Content-Type`, and body bytes.
    pub fn respond_reply(&self, method: &str, target: &str) -> Reply {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let query = Query(query);
        let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        // Fast streaming paths that avoid Value cloning or return binary data.
        if method == "GET" && matches("/api/documents/*", &segments) {
            return document_detail_reply(self, &segments);
        }
        if method == "GET" && matches("/api/conversations/*/*/attachments/*", &segments) {
            return conversation_attachment_reply(self, &segments);
        }
        let route = ROUTES
            .iter()
            .find(|route| route.method == method && matches(route.pattern, &segments));
        let (status, body) = match route {
            Some(route) => (route.handler)(self, &segments, &query),
            None if path.starts_with("/api/conversations") => (404, json!({})),
            None if method == "GET" => (
                200,
                json!({"items": [], "has_more": false, "next_cursor": null}),
            ),
            None => (404, json!({})),
        };
        Reply {
            status,
            content_type: "application/json",
            body: serde_json::to_vec(&body).expect("JSON values serialize"),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A request's query string.
struct Query<'a>(&'a str);

impl Query<'_> {
    fn get(&self, name: &str) -> Option<&str> {
        self.0
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value)
    }
}

/// One route: its method, its path pattern, with `*` for any one segment,
/// and what answers it.
struct Route {
    method: &'static str,
    pattern: &'static str,
    handler: fn(&Served, &[&str], &Query) -> (u16, Value),
}

fn matches(pattern: &str, segments: &[&str]) -> bool {
    let parts: Vec<&str> = pattern.trim_start_matches('/').split('/').collect();
    parts.len() == segments.len()
        && parts
            .iter()
            .zip(segments)
            .all(|(part, segment)| *part == "*" || part == segment)
}

/// What the profile answers; other kinds of record slot in as rows.
const ROUTES: &[Route] = &[
    Route {
        method: "GET",
        pattern: "/health",
        handler: |_, _, _| (200, json!({"status": "ok", "version": "0.3.0"})),
    },
    Route {
        method: "GET",
        pattern: "/api/profile",
        handler: |served, _, _| (200, served.profile.served()),
    },
    Route {
        method: "GET",
        pattern: "/api/documents",
        handler: document_list,
    },
    Route {
        method: "GET",
        pattern: "/api/documents/*/revisions",
        handler: document_history,
    },
    Route {
        method: "GET",
        pattern: "/api/sheets",
        handler: |served, _, query| served.sheets.list(query.get("limit"), query.get("cursor")),
    },
    Route {
        method: "GET",
        pattern: "/api/sheets/*",
        handler: |served, segments, query| {
            served.sheets.detail(segments[2], query.get("revision_id"))
        },
    },
    Route {
        method: "GET",
        pattern: "/api/sheets/*/revisions",
        handler: |served, segments, query| {
            served
                .sheets
                .history(segments[2], query.get("limit"), query.get("cursor"))
        },
    },
    Route {
        method: "GET",
        pattern: "/api/sheets/*/tabs/*/range",
        handler: |served, segments, query| {
            served.sheets.range(segments[2], segments[4], &|name| {
                query.get(name).map(str::to_owned)
            })
        },
    },
    Route {
        method: "GET",
        pattern: "/api/agents",
        handler: agents_list,
    },
    Route {
        method: "GET",
        pattern: "/api/agents/*",
        handler: agent_detail,
    },
    Route {
        method: "GET",
        pattern: "/api/agents/*/inspect",
        handler: agent_inspect,
    },
    Route {
        method: "GET",
        pattern: "/api/agents/*/instructions",
        handler: agent_instructions,
    },
    Route {
        method: "GET",
        pattern: "/api/swarms",
        handler: swarms_list,
    },
    Route {
        method: "GET",
        pattern: "/api/runs",
        handler: runs_list,
    },
    Route {
        method: "GET",
        pattern: "/api/runs/*",
        handler: run_detail,
    },
    Route {
        method: "GET",
        pattern: "/api/status/services",
        handler: status_services,
    },
    Route {
        method: "GET",
        pattern: "/api/events",
        handler: events_list,
    },
    Route {
        method: "GET",
        pattern: "/api/conversations/*/*",
        handler: conversation_page,
    },
    Route {
        method: "POST",
        pattern: "/api/conversations/*/*/read",
        handler: conversation_read,
    },
];

/// A page of revisions, newest first: at most `limit` (100 at most, as
/// Agent Backbone allows) before `before_id`.
fn document_list(served: &Served, _: &[&str], query: &Query) -> (u16, Value) {
    let limit = query
        .get("limit")
        .and_then(|limit| limit.parse::<usize>().ok())
        .unwrap_or(20)
        .clamp(1, 100);
    let before = query.get("before_id").and_then(|id| id.parse::<u64>().ok());
    let mut older = served
        .revisions
        .iter()
        .filter(|revision| before.is_none_or(|before| revision.id < before));
    let items: Vec<&Revision> = older.by_ref().take(limit).collect();
    let has_more = older.next().is_some();
    let next = has_more
        .then(|| items.last().map(|revision| revision.id))
        .flatten();
    (
        200,
        json!({
            "items": items.iter().map(|revision| revision.metadata()).collect::<Vec<_>>(),
            "has_more": has_more,
            "next_before_id": next,
        }),
    )
}

/// Revision `id` with its HTML serialized directly into one byte buffer,
/// avoiding duplicating 32 MiB strings through a `serde_json::Value` tree.
fn document_detail_reply(served: &Served, segments: &[&str]) -> Reply {
    let Some(revision) = segments[2]
        .parse::<u64>()
        .ok()
        .and_then(|id| served.revisions.iter().find(|revision| revision.id == id))
    else {
        return Reply {
            status: 404,
            content_type: "application/json",
            body: b"{}".to_vec(),
        };
    };
    let Ok(html) = document::generate_with(revision.seed, revision.bytes, served.workload.doc_spec)
    else {
        return Reply {
            status: 500,
            content_type: "application/json",
            body: b"{}".to_vec(),
        };
    };
    let meta = serde_json::to_vec(&revision.metadata()).expect("metadata serializes");
    let mut body = Vec::with_capacity(meta.len() + html.len() + html.len() / 16 + 32);
    // Splice `"html":...` before the closing `}` of the metadata JSON object.
    body.extend_from_slice(&meta[..meta.len() - 1]);
    body.extend_from_slice(br#","html":"#);
    serde_json::to_writer(&mut body, &html).expect("HTML string serializes");
    body.push(b'}');
    Reply {
        status: 200,
        content_type: "application/json",
        body,
    }
}

/// Deterministic machine table (4 machines: home + 2 online + 1 offline).
fn machines_for(served: &Served) -> [(String, &'static str, bool, &'static str); 4] {
    [
        (served.profile.machine.clone(), "mac-home", true, "online"),
        ("5e7e550004380002".into(), "linux-build-1", false, "online"),
        ("5e7e550004380003".into(), "linux-build-2", false, "online"),
        ("5e7e550004380004".into(), "edge-worker", false, "offline"),
    ]
}

fn agent_name(index: usize) -> String {
    format!("agent-{index:03}")
}

fn agent_reg_id(index: usize) -> String {
    identity(0xa0, index as u64 + 1)
}

fn agent_record(served: &Served, index: usize, tick: u64) -> Value {
    let machines = machines_for(served);
    let (machine_id, machine_name, _, machine_state) = &machines[index % machines.len()];
    let states = ["busy", "idle", "waiting_for_human", "blocked", "offline"];
    // Churn ~10% of agents each poll deterministically.
    let churn = if (index as u64 + tick).is_multiple_of(10) {
        tick
    } else {
        0
    };
    let state = if *machine_state == "offline" && index % 8 == 3 {
        "offline"
    } else {
        states[(index + churn as usize) % states.len()]
    };
    let online = state != "offline";
    let running = (index as u64 + tick) % 3;
    let queued = (index as u64 + tick / 2) % 2;
    let repo = format!("repo-{}", index % 12);
    let runtime = ["claude", "codex", "antigravity"][index % 3];
    let model = ["claude-opus-5-5", "gpt-6.2-astra", "gemini-4-neon-high"][index % 3];
    let tags = if index.is_multiple_of(5) {
        json!([])
    } else {
        json!([format!("team-{}", index % 6), format!("tier-{}", index % 3)])
    };
    json!({
        "name": agent_name(index),
        "registration_id": agent_reg_id(index),
        "runtime": runtime,
        "model": model,
        "model_source": "runtime",
        "state": state,
        "online": online,
        "state_source": "push",
        "state_since": 1_760_000_000.0 + (index as f64 * 7.0),
        "current_issue": if state == "busy" { json!(500 + (index % 40)) } else { Value::Null },
        "reason": if state == "waiting_for_human" { json!("approval needed") } else { Value::Null },
        "evidence": [],
        "dir": format!("/work/{repo}/{}", if index.is_multiple_of(12) { "coordinator" } else { "worker" }),
        "tags": tags,
        "queued": queued,
        "background": {"running": running, "queued": queued},
        "machine": {"id": machine_id, "name": machine_name},
        "role": served.roles[index],
        "mode": "sandboxed",
        "grants": [],
        "ceilings": [],
    })
}

fn agents_list(served: &Served, _: &[&str], _: &Query) -> (u16, Value) {
    let tick = served.poll_tick.fetch_add(1, Ordering::Relaxed);
    let items: Vec<Value> = (0..served.workload.agents)
        .map(|index| agent_record(served, index, tick))
        .collect();
    (200, json!({"items": items}))
}

fn find_agent_index(served: &Served, name: &str) -> Option<usize> {
    let idx = name.strip_prefix("agent-")?.parse::<usize>().ok()?;
    (idx < served.workload.agents).then_some(idx)
}

fn agent_detail(served: &Served, segments: &[&str], _: &Query) -> (u16, Value) {
    let Some(index) = find_agent_index(served, segments[2]) else {
        return (404, json!({}));
    };
    let tick = served.poll_tick.load(Ordering::Relaxed);
    (200, agent_record(served, index, tick))
}

fn agent_inspect(served: &Served, segments: &[&str], _: &Query) -> (u16, Value) {
    let Some(index) = find_agent_index(served, segments[2]) else {
        return (404, json!({}));
    };
    let tick = served.poll_tick.load(Ordering::Relaxed);
    let mut record = agent_record(served, index, tick);
    record["processes"] = json!([]);
    record["received"] = json!([]);
    (200, record)
}

fn agent_instructions(served: &Served, segments: &[&str], _: &Query) -> (u16, Value) {
    let Some(index) = find_agent_index(served, segments[2]) else {
        return (404, json!({}));
    };
    (
        200,
        json!({
            "agent": agent_name(index),
            "sources": [],
            "rendered": format!("Instructions for {}", agent_name(index)),
        }),
    )
}

/// Agents each swarm takes: its initiator, the four members after it, and
/// one agent outside any swarm before the next.
const SWARM_SPAN: usize = 6;

/// Swarm `idx`: its initiator and its members, the first of them its
/// coordinator.
fn swarm(idx: usize) -> (usize, Vec<usize>) {
    let initiator = idx * SWARM_SPAN;
    (initiator, (initiator + 1..=initiator + 4).collect())
}

/// Each agent's role, from the swarms [`swarms_list`] serves.
fn roles(workload: &Workload) -> Vec<&'static str> {
    let mut roles: Vec<_> = (0..workload.agents)
        .map(|index| {
            if index.is_multiple_of(12) {
                "coordinator"
            } else {
                "main"
            }
        })
        .collect();
    for idx in 0..workload.swarms {
        let (_, members) = swarm(idx);
        for (at, member) in members.into_iter().enumerate() {
            roles[member] = if at == 0 {
                "swarm_coordinator"
            } else {
                "swarm_member"
            };
        }
    }
    roles
}

fn swarms_list(served: &Served, _: &[&str], _: &Query) -> (u16, Value) {
    if served.workload.swarms == 0 || served.workload.agents == 0 {
        return (200, json!({"items": []}));
    }
    let stages = [
        ("developing", None, None, None),
        ("queued", Some(2u64), None, None),
        ("merging", None, Some("final_tests"), None),
        ("pr_open", None, None, None),
        ("merged", None, None, None),
        ("stalled", None, None, Some(("tests_failed", "flaky test"))),
    ];
    let tick = served.poll_tick.load(Ordering::Relaxed);
    let mut items = Vec::with_capacity(served.workload.swarms);
    for idx in 0..served.workload.swarms {
        let (initiator_idx, member_indices) = swarm(idx);
        let initiator = agent_name(initiator_idx);
        let members: Vec<String> = member_indices.into_iter().map(agent_name).collect();
        let coordinator = members
            .first()
            .cloned()
            .unwrap_or_else(|| initiator.clone());
        let (stage, queue_position, step, stall) =
            stages[(idx + (tick as usize / 8)) % stages.len()];
        let mut integration = json!({
            "stage": stage,
            "since": "2026-12-04T09:00:00Z",
            "limit_seconds": 1800,
        });
        if let Some(pos) = queue_position {
            integration["queue_position"] = json!(pos);
        }
        if let Some(step) = step {
            integration["step"] = json!(step);
        }
        if let Some((code, detail)) = stall {
            integration["stall"] = json!({"code": code, "detail": detail});
        }
        items.push(json!({
            "name": format!("swarm-{idx:02}"),
            "status": "active",
            "initiator": initiator,
            "coordinator": coordinator,
            "members": members,
            "integration": integration,
        }));
    }
    (200, json!({"items": items}))
}

fn run_record(served: &Served, index: usize, tick: u64) -> Value {
    let run_id = identity(0xb0, index as u64 + 1);
    let agent_idx = if served.workload.agents > 0 {
        index % served.workload.agents
    } else {
        0
    };
    let kinds = ["review", "build", "test"];
    let kind = kinds[index % kinds.len()];
    let state = if (index + tick as usize).is_multiple_of(3) {
        "queued"
    } else {
        "running"
    };
    let mut entry = json!({
        "run_id": run_id,
        "agent_id": agent_reg_id(agent_idx),
        "agent": agent_name(agent_idx),
        "kind": kind,
        "label": format!("{kind} run {index}"),
        "state": state,
        "waiting_on": if state == "queued" { json!("worker slot") } else { Value::Null },
        "queued_at": "2026-12-04T09:00:00Z",
        "started_at": if state == "running" { json!("2026-12-04T09:01:00Z") } else { Value::Null },
        "finished_at": Value::Null,
        "exit_code": Value::Null,
        "progress": format!("step {}", (index as u64 + tick) % 20),
        "session": format!("run-{run_id}"),
    });
    if kind == "review" {
        entry["review"] = json!({
            "runtime": if index.is_multiple_of(2) { "codex" } else { "claude" },
            "model": if index.is_multiple_of(2) { "gpt-6.2-sol" } else { "claude-opus-5-5" },
            "effort": "high",
        });
    }
    entry
}

fn runs_list(served: &Served, _: &[&str], _: &Query) -> (u16, Value) {
    let tick = served.poll_tick.load(Ordering::Relaxed);
    let items: Vec<Value> = (0..served.workload.runs)
        .map(|index| run_record(served, index, tick))
        .collect();
    (200, json!({"items": items}))
}

fn run_detail(served: &Served, segments: &[&str], _: &Query) -> (u16, Value) {
    let target = segments[2];
    let tick = served.poll_tick.load(Ordering::Relaxed);
    for index in 0..served.workload.runs {
        if identity(0xb0, index as u64 + 1) == target {
            return (200, run_record(served, index, tick));
        }
    }
    (404, json!({}))
}

fn status_services(served: &Served, _: &[&str], _: &Query) -> (u16, Value) {
    let machines: Vec<Value> = machines_for(served)
        .into_iter()
        .map(|(id, name, home, state)| {
            json!({
                "id": id,
                "name": name,
                "home": home,
                "state": state,
                "joined_at": "2026-12-01T00:00:00Z",
                "last_seen": if state == "offline" { json!("2026-12-04T08:00:00Z") } else { Value::Null },
            })
        })
        .collect();
    (200, json!({"machines": machines}))
}

fn events_list(served: &Served, _: &[&str], query: &Query) -> (u16, Value) {
    let limit = query
        .get("limit")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(50)
        .min(200);
    let count = served.workload.agents.min(limit);
    let items: Vec<Value> = (0..count)
        .map(|i| {
            json!({
                "id": i as u64 + 1,
                "kind": "agent.state",
                "agent": agent_name(i),
                "created_at": format!("2026-12-04T09:{:02}:{:02}Z", i / 60 % 60, i % 60),
                "summary": format!("agent-{i:03} updated"),
            })
        })
        .collect();
    (
        200,
        json!({"items": items, "has_more": false, "next_cursor": null}),
    )
}

/// Minimal valid 16x16 baseline JFIF JPEG, with a COM marker carrying the seed.
const MINIMAL_JPEG: &[u8] = &[
    0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00, 0x48,
    0x00, 0x48, 0x00, 0x00, 0xff, 0xc0, 0x00, 0x11, 0x08, 0x00, 0x10, 0x00, 0x10, 0x03, 0x01, 0x22,
    0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01, 0xff, 0xc4, 0x00, 0x1f, 0x00, 0x00, 0x01, 0x05, 0x01,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03,
    0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0xff, 0xc4, 0x00, 0xb5, 0x10, 0x00, 0x02, 0x01,
    0x03, 0x03, 0x02, 0x04, 0x03, 0x05, 0x05, 0x04, 0x04, 0x00, 0x00, 0x01, 0x7d, 0x01, 0x02, 0x03,
    0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14,
    0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0, 0x24, 0x33, 0x62,
    0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x34,
    0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54,
    0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74,
    0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93,
    0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa,
    0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8,
    0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5,
    0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa, 0xff,
    0xc4, 0x00, 0x1f, 0x01, 0x00, 0x03, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b,
    0xff, 0xc4, 0x00, 0xb5, 0x11, 0x00, 0x02, 0x01, 0x02, 0x04, 0x04, 0x03, 0x04, 0x07, 0x05, 0x04,
    0x04, 0x00, 0x01, 0x02, 0x77, 0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12,
    0x41, 0x51, 0x07, 0x61, 0x71, 0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1,
    0x09, 0x23, 0x33, 0x52, 0xf0, 0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1,
    0x17, 0x18, 0x19, 0x1a, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43,
    0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63,
    0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82,
    0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99,
    0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7,
    0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5,
    0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3,
    0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x06, 0x06, 0x06, 0x06,
    0x06, 0x06, 0x0a, 0x06, 0x06, 0x0a, 0x0e, 0x0a, 0x0a, 0x0a, 0x0e, 0x12, 0x0e, 0x0e, 0x0e, 0x0e,
    0x12, 0x17, 0x12, 0x12, 0x12, 0x12, 0x12, 0x17, 0x1c, 0x17, 0x17, 0x17, 0x17, 0x17, 0x17, 0x1c,
    0x1c, 0x1c, 0x1c, 0x1c, 0x1c, 0x1c, 0x1c, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x27, 0x27, 0x27,
    0x27, 0x27, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0x2c, 0xff, 0xdb, 0x00, 0x43,
    0x01, 0x07, 0x07, 0x07, 0x0b, 0x0a, 0x0b, 0x13, 0x0a, 0x0a, 0x13, 0x2e, 0x1f, 0x1a, 0x1f, 0x2e,
    0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e,
    0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e,
    0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0x2e, 0xff, 0xdd, 0x00, 0x04,
    0x00, 0x01, 0xff, 0xda, 0x00, 0x0c, 0x03, 0x01, 0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3f, 0x00,
    0xf2, 0xab, 0x1d, 0x0f, 0xa7, 0xcb, 0x5d, 0x9d, 0x86, 0x85, 0xd3, 0xe5, 0xae, 0xc6, 0xc3, 0x43,
    0xe9, 0xf2, 0xd7, 0x67, 0x63, 0xa1, 0x74, 0xf9, 0x6b, 0x5c, 0x76, 0x79, 0xbe, 0xa1, 0xc2, 0xbc,
    0x47, 0xf0, 0xea, 0x7f, 0xff, 0xd9,
];

fn synthetic_attachment(seed: u64, index: usize) -> (&'static str, Vec<u8>) {
    if index.is_multiple_of(2) {
        let mut rng = Rng(seed.wrapping_add(index as u64 + 1));
        ("image/png", document::png(&mut rng, 128, 96))
    } else {
        let tag = format!("stress-attachment-{seed}-{index}");
        let mut out = Vec::with_capacity(MINIMAL_JPEG.len() + tag.len() + 4);
        out.extend_from_slice(&MINIMAL_JPEG[..2]);
        out.extend_from_slice(&[0xff, 0xfe]);
        let len = (tag.len() + 2) as u16;
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(tag.as_bytes());
        out.extend_from_slice(&MINIMAL_JPEG[2..]);
        ("image/jpeg", out)
    }
}

/// Images an owner's conversation message carries at most.
const OWNER_IMAGES: usize = 4;

fn attachment_id(index: usize) -> String {
    identity(0xc0, index as u64 + 1)
}

fn markdown_entry_text(index: usize) -> String {
    let mut text = format!(
        "### Entry {index}\n\nSummary for message **{index}** with `inline_code_{index}` and a [reference](https://example.invalid/{index}).\n\n\
         - Item A: verified measurement point `{}`\n\
         - Item B: latency budget and memory delta check\n\n\
         ```rust\nfn step_{index}(n: usize) -> usize {{ n.wrapping_mul(31) + {index} }}\n```\n\n",
        index * 17
    );
    while text.len() < 1000 {
        let _ = write!(
            text,
            "Additional structured diagnostic notes for entry {index} covering layout, rendering, and transport behavior. "
        );
    }
    text.truncate(1024);
    text
}

fn conversation_entry(served: &Served, id: u64, images: usize) -> Value {
    let idx = (id - 1) as usize;
    let owner = idx.is_multiple_of(2);
    let mut attachments = Vec::new();
    if owner && images > 0 {
        let owner_slot = idx / 2;
        let owner_total = served.workload.conversation_messages.div_ceil(2).max(1);
        let start = owner_slot * images / owner_total;
        let end = ((owner_slot + 1) * images / owner_total).min(images);
        for att_idx in start..end.min(start + OWNER_IMAGES) {
            let (media_type, bytes) = synthetic_attachment(served.seed, att_idx);
            attachments.push(json!({
                "attachment_id": attachment_id(att_idx),
                "media_type": media_type,
                "bytes": bytes.len() as u64,
            }));
        }
    }
    let author = if owner {
        json!({"type": "owner"})
    } else {
        json!({"type": "agent", "agent_id": AUTHOR_ID, "name": "stress"})
    };
    json!({
        "id": id,
        "kind": "message",
        "text": markdown_entry_text(idx),
        "created_at": format!("2026-12-04T09:{:02}:{:02}Z", (id / 60) % 60, id % 60),
        "author": author,
        "delivery": if owner { json!("delivered") } else { Value::Null },
        "attachments": attachments,
    })
}

fn conversation_page(served: &Served, segments: &[&str], query: &Query) -> (u16, Value) {
    let total = served.workload.conversation_messages as u64;
    if total == 0 {
        return (404, json!({}));
    }
    let kind = segments[2];
    let artifact_id = segments[3];
    let limit = query
        .get("limit")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(50)
        .clamp(1, 500);
    let ids: Vec<u64> = if let Some(requested) = query.get("entries") {
        requested
            .split(',')
            .filter_map(|part| part.parse::<u64>().ok())
            .filter(|&id| id >= 1 && id <= total)
            .take(50)
            .collect()
    } else {
        let end = query
            .get("before")
            .and_then(|cursor| {
                cursor
                    .strip_prefix('e')
                    .unwrap_or(cursor)
                    .parse::<u64>()
                    .ok()
            })
            .map(|before| before.saturating_sub(1).min(total))
            .unwrap_or(total);
        let start = end.saturating_sub(limit) + 1;
        if end == 0 {
            Vec::new()
        } else {
            (start..=end).collect()
        }
    };
    let older = ids
        .first()
        .copied()
        .filter(|&first| first > 1 && query.get("entries").is_none())
        .map(|first| format!("e{first}"));
    let entries: Vec<Value> = ids
        .into_iter()
        .map(|id| conversation_entry(served, id, served.workload.conversation_images))
        .collect();
    let responsible = json!({
        "agent_id": AUTHOR_ID,
        "name": "stress",
        "status": "active",
        "responsible": true,
    });
    (
        200,
        json!({
            "kind": kind,
            "artifact_id": artifact_id,
            "responsible": responsible,
            "participants": [responsible],
            "total": total,
            "unread": 0,
            "read_through": total,
            "entries": entries,
            "older": older,
        }),
    )
}

fn conversation_attachment_reply(served: &Served, segments: &[&str]) -> Reply {
    let id = segments[5];
    for idx in 0..served.workload.conversation_images {
        if attachment_id(idx) == id {
            let (content_type, body) = synthetic_attachment(served.seed, idx);
            return Reply {
                status: 200,
                content_type,
                body,
            };
        }
    }
    Reply {
        status: 404,
        content_type: "application/json",
        body: b"{}".to_vec(),
    }
}

fn conversation_read(served: &Served, _: &[&str], _: &Query) -> (u16, Value) {
    let total = served.workload.conversation_messages as u64;
    if total == 0 {
        return (404, json!({}));
    }
    (
        200,
        json!({"read_through": total, "unread": 0, "total": total}),
    )
}

fn stream_sse(served: &Served, target: &str, mut stream: UnixStream) -> io::Result<()> {
    let (_, query_str) = target.split_once('?').unwrap_or((target, ""));
    let query = Query(query_str);
    let once = query.get("once") == Some("1");
    stream.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
    )?;
    let hello = format!(
        "event: hello\ndata: {{\"instance_id\":\"{}\",\"cursor\":\"{}:1\"}}\n\n",
        served.profile.instance, served.profile.instance
    );
    stream.write_all(hello.as_bytes())?;
    stream.flush()?;
    let mut seq = 1u64;
    let states = ["busy", "idle", "waiting_for_human"];
    loop {
        stream.write_all(b": heartbeat\n\n")?;
        if served.workload.agents > 0 {
            let idx = (seq as usize) % served.workload.agents;
            let state = states[(seq as usize) % states.len()];
            let frame = format!(
                "id: {}:{}\nevent: agent.state\ndata: {{\"agent\":\"{}\",\"registration_id\":\"{}\",\"state\":\"{}\",\"since\":{}.0}}\n\n",
                served.profile.instance,
                seq + 1,
                agent_name(idx),
                agent_reg_id(idx),
                state,
                1_760_000_000 + seq
            );
            stream.write_all(frame.as_bytes())?;
        }
        if served.workload.runs > 0 && seq.is_multiple_of(2) {
            let frame = format!(
                "id: {}:{}\nevent: run.changed\ndata: {{\"run_id\":\"{}\"}}\n\n",
                served.profile.instance,
                seq + 2,
                identity(0xb0, (seq % served.workload.runs as u64) + 1)
            );
            stream.write_all(frame.as_bytes())?;
        }
        stream.flush()?;
        if once {
            break;
        }
        seq += 1;
        thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// The newest revision of document `document_id`: each has only one.
fn document_history(served: &Served, segments: &[&str], _: &Query) -> (u16, Value) {
    match served
        .revisions
        .iter()
        .find(|revision| revision.document_id == segments[2])
    {
        Some(revision) => (
            200,
            json!({"items": [{
                "revision_id": revision.id.to_string(),
                "created_at": revision.metadata()["created_at"],
                "author_name": "stress",
                "agent_name": null,
            }]}),
        ),
        None => (404, json!({})),
    }
}

/// Answers requests on a new socket at `path`, whose directory must exist
/// with mode 0700, until the process ends. Each request is logged to `log`
/// as a JSON line, with its `CLOCK_MONOTONIC` time.
pub fn listen(served: Arc<Served>, path: &Path, log: File) -> io::Result<()> {
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    let log = Arc::new(Mutex::new(log));
    thread::Builder::new()
        .name("served profile".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let served = Arc::clone(&served);
                let log = Arc::clone(&log);
                let _ = thread::Builder::new()
                    .name("served request".into())
                    .spawn(move || {
                        let _ = answer(&served, stream, &log);
                    });
            }
        })?;
    Ok(())
}

/// Reads one request from `stream`, answers it and closes the connection.
fn answer(served: &Served, stream: UnixStream, log: &Mutex<File>) -> io::Result<()> {
    // Every connection is logged, whatever became of it.
    let mut record = json!({"monotonic_ns": monotonic_ns()});
    let result = exchange(served, stream, &mut record);
    record["done_ns"] = json!(monotonic_ns());
    if let Err(error) = &result {
        record["error"] = json!(error.to_string());
    }
    if let Ok(mut log) = log.lock() {
        // One write, so a reader never sees half a line.
        log.write_all(format!("{record}\n").as_bytes())?;
    }
    result
}

/// Reads one request, answers it, and notes what happened in `record`.
fn exchange(served: &Served, stream: UnixStream, record: &mut Value) -> io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?).take(64 * 1024);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
        record["error"] = json!("no request line");
        return Ok(());
    };
    let (method, target) = (method.to_owned(), target.to_owned());
    record["method"] = json!(method);
    record["target"] = json!(target);
    let mut length = 0usize;
    let mut wants_sse = false;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header == "\r\n" || header == "\n" {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap_or(0);
            } else if name.eq_ignore_ascii_case("x-backbone-request-id") {
                record["request_id"] = json!(value.trim());
            } else if name.eq_ignore_ascii_case("accept") && value.contains("text/event-stream") {
                wants_sse = true;
            }
        }
    }
    // A body is read and ignored: the fixture accepts no writes.
    let mut reader = reader.into_inner();
    io::copy(
        &mut (&mut reader).take(length.min(8 << 20) as u64),
        &mut io::sink(),
    )?;
    let (path, _) = target.split_once('?').unwrap_or((&target, ""));
    if method == "GET" && (path == "/api/stream" || (path == "/api/events" && wants_sse)) {
        record["status"] = json!(200);
        return stream_sse(served, &target, stream);
    }
    let reply = served.respond_reply(&method, &target);
    record["status"] = json!(reply.status);
    record["bytes"] = json!(reply.body.len());
    let reason = if reply.status == 200 { "OK" } else { "Error" };
    let mut stream = stream;
    stream.write_all(
        format!(
            "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            reply.status,
            reply.content_type,
            reply.body.len()
        )
        .as_bytes(),
    )?;
    stream.write_all(&reply.body)?;
    stream.flush()
}

/// Writes the `backbone` command the app runs to find the profile: it
/// answers only `profiles list --json` and `profiles show --json -- ID`.
pub fn write_cli(directory: &Path, profile: &Profile, entry: &Value) -> io::Result<()> {
    let quote = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
    let listed = quote(&json!({"profiles": [entry]}).to_string());
    let shown = quote(&entry.to_string());
    let script = format!(
        "#!/bin/sh\n\
         if [ \"$#\" -eq 3 ] && [ \"$1\" = profiles ] && [ \"$2\" = list ] && [ \"$3\" = --json ]; then\n\
         \x20   printf '%s' {listed}; exit 0\n\
         fi\n\
         if [ \"$#\" -eq 5 ] && [ \"$1\" = profiles ] && [ \"$2\" = show ] && [ \"$3\" = --json ] && [ \"$4\" = -- ] && [ \"$5\" = {} ]; then\n\
         \x20   printf '%s' {shown}; exit 0\n\
         fi\n\
         exit 2\n",
        profile.id
    );
    let path = directory.join("backbone");
    fs::write(&path, script)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn served(count: u64) -> Served {
        let profile = Profile {
            id: "0a1b2c3d4e5f".into(),
            instance: "0190c3a2c1107a3b8c9d0e1f2a3b4c5d".into(),
            machine: "5f2c9e0d1b7a4e38".into(),
            protocol: 2,
        };
        Served::new(profile, count, 20_000, 1, &|| Ok(())).unwrap()
    }

    fn get(served: &Served, target: &str) -> (u16, Value) {
        let (status, body) = served.respond("GET", target);
        (status, serde_json::from_slice(&body).unwrap())
    }

    #[test]
    fn the_catalog_pages_twenty_at_a_time_newest_first() {
        let served = served(45);
        let (_, first) = get(&served, "/api/documents?limit=20");
        assert_eq!(first["items"].as_array().unwrap().len(), 20);
        assert_eq!(first["items"][0]["id"], 45);
        assert_eq!(first["has_more"], true);
        assert_eq!(first["next_before_id"], 26);
        let (_, last) = get(&served, "/api/documents?limit=20&before_id=6");
        assert_eq!(last["items"].as_array().unwrap().len(), 5);
        assert_eq!(last["has_more"], false);
        assert_eq!(last["next_before_id"], Value::Null);
    }

    #[test]
    fn a_revision_s_html_matches_its_size_and_digest() {
        let served = served(3);
        let (status, detail) = get(&served, "/api/documents/2");
        assert_eq!(status, 200);
        let html = detail["html"].as_str().unwrap();
        assert_eq!(html.len(), 20_000);
        assert_eq!(detail["content_bytes"], 20_000);
        assert_eq!(
            detail["content_sha256"],
            hex(&Sha256::digest(html.as_bytes()))
        );
        let id = detail["document_id"].as_str().unwrap();
        let (_, history) = get(&served, &format!("/api/documents/{id}/revisions?limit=1"));
        assert_eq!(history["items"][0]["revision_id"], "2");
        assert_eq!(get(&served, "/api/documents/9").0, 404);
    }

    #[test]
    fn the_profile_reports_the_protocol_asked_for() {
        let mut served = served(1);
        assert_eq!(get(&served, "/api/profile").1["protocol_version"], 2);
        served.profile.protocol = 1;
        assert_eq!(get(&served, "/api/profile").1["protocol_version"], 1);
        let entry = served.profile.entry(Path::new("/s"), Path::new("/t"));
        assert_eq!(entry["protocol_version"], 1);
    }

    #[test]
    fn documents_are_bounded_and_stop_when_the_run_must() {
        let profile = served(1).profile;
        let ok = || Ok(());
        assert!(Served::new(profile.clone(), MAX_DOCUMENTS + 1, 1_000, 1, &ok).is_err());
        assert!(Served::new(profile.clone(), 1, document::SERVED_LIMIT + 1, 1, &ok).is_err());
        let stop = || Err("the guard reports a breach".to_owned());
        assert!(
            Served::new(profile, 2, 20_000, 1, &stop)
                .err()
                .is_some_and(|error| error.contains("breach"))
        );
    }

    #[test]
    fn synthetic_roster_swarms_runs_conversations_and_sse_serve_valid_payloads() {
        let profile = served(1).profile;
        let workload = Workload {
            doc_spec: document::Spec {
                json_blocks: 1,
                json_bytes: 2_048,
                plain_images: false,
            },
            agents: 240,
            swarms: 24,
            runs: 120,
            conversation_messages: 60,
            conversation_images: 12,
            sheets: sheets::Spec::default(),
        };
        // Every swarm needs six agents of its own.
        for swarms in [41, usize::MAX] {
            let crowded = Workload {
                doc_spec: workload.doc_spec,
                agents: 240,
                swarms,
                runs: 0,
                conversation_messages: 0,
                conversation_images: 0,
                sheets: sheets::Spec::default(),
            };
            assert!(
                Served::with_workload(profile.clone(), 1, 24_000, 7, crowded, &|| Ok(())).is_err()
            );
        }
        // Three messages are two owner messages, with four images each at most.
        for (images, fits) in [(8, true), (9, false)] {
            let pictured = Workload {
                doc_spec: workload.doc_spec,
                agents: 0,
                swarms: 0,
                runs: 0,
                conversation_messages: 3,
                conversation_images: images,
                sheets: sheets::Spec::default(),
            };
            assert_eq!(
                Served::with_workload(profile.clone(), 1, 24_000, 7, pictured, &|| Ok(())).is_ok(),
                fits
            );
        }
        let fixture = Served::with_workload(profile, 1, 24_000, 7, workload, &|| Ok(())).unwrap();
        let (status, agents) = get(&fixture, "/api/agents");
        assert_eq!(status, 200);
        assert_eq!(agents["items"].as_array().unwrap().len(), 240);
        let (status, single) = get(&fixture, "/api/agents/agent-005");
        assert_eq!(status, 200);
        assert_eq!(single["name"], "agent-005");
        let (status, swarms) = get(&fixture, "/api/swarms");
        assert_eq!(status, 200);
        assert_eq!(swarms["items"].as_array().unwrap().len(), 24);
        // Roles agree with the swarms served, in the names Access groups by.
        let roles: std::collections::HashMap<&str, &str> = agents["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| (a["name"].as_str().unwrap(), a["role"].as_str().unwrap()))
            .collect();
        for swarm in swarms["items"].as_array().unwrap() {
            assert_eq!(
                roles[swarm["coordinator"].as_str().unwrap()],
                "swarm_coordinator"
            );
            for member in swarm["members"].as_array().unwrap().iter().skip(1) {
                assert_eq!(roles[member.as_str().unwrap()], "swarm_member");
            }
        }
        assert!(roles.values().all(|role| {
            ["coordinator", "main", "swarm_coordinator", "swarm_member"].contains(role)
        }));
        let stages: std::collections::HashSet<&str> = swarms["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["integration"]["stage"].as_str())
            .collect();
        assert_eq!(stages.len(), 6);
        let (status, runs) = get(&fixture, "/api/runs");
        assert_eq!(status, 200);
        assert_eq!(runs["items"].as_array().unwrap().len(), 120);
        let (status, services) = get(&fixture, "/api/status/services");
        assert_eq!(status, 200);
        assert_eq!(services["machines"].as_array().unwrap().len(), 4);
        let (status, page) = get(&fixture, "/api/conversations/document/doc1?limit=25");
        assert_eq!(status, 200);
        assert_eq!(page["total"], 60);
        assert_eq!(page["entries"].as_array().unwrap().len(), 25);
        assert_eq!(page["older"], "e36");
        let (status, read_ack) = {
            let (s, b) = fixture.respond("POST", "/api/conversations/document/doc1/read");
            (s, serde_json::from_slice::<Value>(&b).unwrap())
        };
        assert_eq!(status, 200);
        assert_eq!(read_ack["read_through"], 60);
        let png = fixture.respond_reply(
            "GET",
            &format!(
                "/api/conversations/document/doc1/attachments/{}",
                attachment_id(0)
            ),
        );
        assert_eq!(png.status, 200);
        assert_eq!(png.content_type, "image/png");
        assert!(png.body.starts_with(b"\x89PNG\r\n\x1a\n"));
        let jpg = fixture.respond_reply(
            "GET",
            &format!(
                "/api/conversations/document/doc1/attachments/{}",
                attachment_id(1)
            ),
        );
        assert_eq!(jpg.status, 200);
        assert_eq!(jpg.content_type, "image/jpeg");
        assert!(jpg.body.starts_with(&[0xff, 0xd8]));

        // Verify SSE endpoint streams hello + heartbeat + agent.state over UDS.
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("sse.sock");
        let log = File::create(dir.path().join("req.jsonl")).unwrap();
        listen(Arc::new(fixture), &sock, log).unwrap();
        let mut conn = UnixStream::connect(&sock).unwrap();
        conn.write_all(
            b"GET /api/events?once=1 HTTP/1.1\r\nHost: localhost\r\nAccept: text/event-stream\r\nConnection: close\r\n\r\n",
        )
        .unwrap();
        let mut raw = String::new();
        conn.read_to_string(&mut raw).unwrap();
        assert!(raw.contains("Content-Type: text/event-stream"));
        assert!(raw.contains("event: hello"));
        assert!(raw.contains(": heartbeat"));
        assert!(raw.contains("event: agent.state"));
    }

    #[test]
    fn other_reads_get_an_empty_page() {
        let served = served(1);
        assert_eq!(get(&served, "/api/agents").1["items"], json!([]));
        assert_eq!(get(&served, "/api/conversations/x").0, 404);
        assert_eq!(served.respond("POST", "/api/documents").0, 404);
    }

    #[test]
    fn it_answers_over_its_socket() {
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("api.sock");
        let log = File::create(directory.path().join("requests.jsonl")).unwrap();
        listen(Arc::new(served(2)), &socket, log).unwrap();
        let mode = fs::metadata(&socket).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let mut stream = UnixStream::connect(&socket).unwrap();
        stream
            .write_all(
                b"GET /api/documents/1 HTTP/1.1\r\nHost: localhost\r\nX-Backbone-Request-ID: r-1\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        let mut reply = Vec::new();
        stream.read_to_end(&mut reply).unwrap();
        let text = String::from_utf8(reply).unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 200 OK"));
        assert!(head.contains(&format!("Content-Length: {}", body.len())));
        let detail: Value = serde_json::from_str(body).unwrap();
        assert_eq!(detail["html"].as_str().unwrap().len(), 20_000);
        // The log line follows the reply.
        let logged = directory.path().join("requests.jsonl");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !fs::read_to_string(&logged).unwrap().ends_with('\n')
            && std::time::Instant::now() < deadline
        {
            thread::sleep(std::time::Duration::from_millis(10));
        }
        let line: Value =
            serde_json::from_str(fs::read_to_string(&logged).unwrap().trim()).unwrap();
        assert_eq!(line["request_id"], "r-1");
        assert_eq!(line["target"], "/api/documents/1");
    }
}
