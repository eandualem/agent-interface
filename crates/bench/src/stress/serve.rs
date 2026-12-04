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

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::host::monotonic_ns;
use crate::document;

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

/// Everything the profile serves.
pub struct Served {
    pub profile: Profile,
    /// Newest, highest ID, first.
    pub revisions: Vec<Revision>,
}

/// A 32-digit hexadecimal identity derived from `n`.
fn identity(kind: u8, n: u64) -> String {
    format!("{:02x}{:030x}", kind, n)
}

impl Served {
    /// Serves `count` Documents of `bytes` bytes each, revision IDs 1 to
    /// `count`, each generated from `seed` plus its ID. Each is generated
    /// once here for its digest and then dropped.
    pub fn new(
        profile: Profile,
        count: u64,
        bytes: usize,
        seed: u64,
        check: &dyn Fn() -> Result<(), String>,
    ) -> Result<Self, String> {
        if count > MAX_DOCUMENTS {
            return Err(format!("--documents: at most {MAX_DOCUMENTS}"));
        }
        if bytes > document::LIMIT {
            return Err(format!(
                "--document-bytes: at most the stress fixture's limit, {}",
                document::LIMIT
            ));
        }
        let workers = thread::available_parallelism().map_or(4, usize::from);
        let ids: Vec<u64> = (1..=count).collect();
        let mut revisions = Vec::new();
        // A batch at a time, checking between batches that the run may go on.
        for chunk in ids.chunks(workers.max(1)) {
            check()?;
            let made: Vec<Result<Revision, String>> = thread::scope(|scope| {
                let handles: Vec<_> = chunk
                    .iter()
                    .map(|&id| {
                        scope.spawn(move || {
                            let html = document::generate(seed + id, bytes)?;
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
        Ok(Self { profile, revisions })
    }

    /// The reply to `method target`: status and JSON body.
    pub fn respond(&self, method: &str, target: &str) -> (u16, Vec<u8>) {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let query = Query(query);
        let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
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
        (
            status,
            serde_json::to_vec(&body).expect("JSON values serialize"),
        )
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
        handler: |_, _, _| (200, json!({"status": "ok", "version": "0.2.0"})),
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
        pattern: "/api/documents/*",
        handler: document_detail,
    },
    Route {
        method: "GET",
        pattern: "/api/documents/*/revisions",
        handler: document_history,
    },
];

/// A page of revisions, newest first: at most `limit` (20 at most) before
/// `before_id`.
fn document_list(served: &Served, _: &[&str], query: &Query) -> (u16, Value) {
    let limit = query
        .get("limit")
        .and_then(|limit| limit.parse::<usize>().ok())
        .unwrap_or(20)
        .clamp(1, 20);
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

/// Revision `id` with its HTML, generated now.
fn document_detail(served: &Served, segments: &[&str], _: &Query) -> (u16, Value) {
    let Some(revision) = segments[2]
        .parse::<u64>()
        .ok()
        .and_then(|id| served.revisions.iter().find(|revision| revision.id == id))
    else {
        return (404, json!({}));
    };
    match document::generate(revision.seed, revision.bytes) {
        Ok(html) => {
            let mut body = revision.metadata();
            body["html"] = Value::String(html);
            (200, body)
        }
        Err(_) => (500, json!({})),
    }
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
            }
        }
    }
    // A body is read and ignored: the fixture accepts no writes.
    let mut reader = reader.into_inner();
    io::copy(
        &mut (&mut reader).take(length.min(8 << 20) as u64),
        &mut io::sink(),
    )?;
    let (status, body) = served.respond(&method, &target);
    record["status"] = json!(status);
    record["bytes"] = json!(body.len());
    let reason = if status == 200 { "OK" } else { "Error" };
    let mut stream = stream;
    stream.write_all(
        format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .as_bytes(),
    )?;
    stream.write_all(&body)?;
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
        assert!(Served::new(profile.clone(), 1, document::LIMIT + 1, 1, &ok).is_err());
        let stop = || Err("the guard reports a breach".to_owned());
        assert!(
            Served::new(profile, 2, 20_000, 1, &stop)
                .err()
                .is_some_and(|error| error.contains("breach"))
        );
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
