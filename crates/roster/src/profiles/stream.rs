//! The Rust service's push stream: agent states and waits, runs, and the
//! owner's presence, as they change, and a signal to read the roster again for
//! everything else.

use std::time::Duration;

use serde::Deserialize;
use serde_json::value::RawValue;

use super::{Connection, Error, presence::Presence, runs::Run};
use crate::{
    Background, HeldQueue, Waiting, lenient, lenient_object, object, transport::local, within_depth,
};

/// The service writes a comment every 15 seconds while nothing else happens,
/// so three missed ones mean a broken stream.
const QUIET: Duration = Duration::from_secs(45);
/// Far above any frame of the contract.
const LINE_LIMIT: usize = 64 * 1024;

/// What one frame of the push stream changes in the roster.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// Read the roster again: the stream opened, events were missed, or a
    /// change could not be read.
    Read,
    /// An agent's place in the team changed, from `agent.place`, or its access
    /// record or what a launch makes of that, from `agent.access`. Only the list
    /// tells how: an access record's revision counts its edits alone.
    PlaceOrAccess,
    /// A step of an agent's own restart, from `agent.restart`. Only the list and
    /// an inspection tell whose it is and how it went.
    Restart {
        /// The restart's number.
        id: u64,
        /// Whether it is still under way after this step.
        under_way: bool,
    },
    /// A run as it is now, queued, running or ended, from `run.changed`.
    Run(Box<Run>),
    /// An agent's new state, from `agent.state`.
    State {
        /// The agent's name.
        agent: String,
        /// The agent's registration.
        registration_id: String,
        /// The new state, as the agents list writes it.
        state: String,
        /// Why, for a waiting or blocked agent.
        reason: Option<String>,
        /// Since when, in Unix seconds.
        since: Option<f64>,
        /// The issue it works on: `Some(None)` for none, and `None` when the
        /// frame does not say, as from an older service.
        issue: Option<Option<u64>>,
    },
    /// What an agent waits on, its background counts and its terminal
    /// queue, from `agent.changed`.
    Waits {
        /// The agent's name.
        agent: String,
        /// The agent's registration.
        registration_id: String,
        /// What it waits on; none when it waits on nothing.
        waiting: Option<Waiting>,
        /// Its background counts.
        background: Option<Background>,
        /// What holds its terminal deliveries and how many wait, the held
        /// one included; none from a service that does not send `queued`.
        queue: Option<(Option<HeldQueue>, u64)>,
    },
    /// The owner's presence, chosen here or elsewhere, from `presence`.
    Presence(Presence),
    /// An agent's clean browser opened or closed, from
    /// `agent.browser.changed`.
    Browser {
        /// The agent's name.
        agent: String,
        /// Its browser as it is now.
        browser: crate::AgentBrowserLink,
    },
    /// An agent's preview browser opened or closed, from
    /// `agent.preview_browser.changed`.
    PreviewBrowser {
        /// The agent's name.
        agent: String,
        /// Its preview browser as it is now.
        browser: crate::AgentBrowserLink,
    },
}

impl Connection {
    /// Follow this profile's push stream until `cancel` is stopped, calling
    /// `changed` with each frame that changes the roster: a state or wait to
    /// apply to an agent, a run, a step of an agent's own restart, a new place or
    /// access, the owner's presence, or [`Change::Read`] when the stream opens or the service says
    /// events were missed. A service that doesn't know a kind ignores it.
    /// No cursor is kept: a stream that is opened again starts with a read.
    ///
    /// A service without the stream is `Unsupported`. A stream that ends while
    /// live is an error. Blocks its caller, which is an I/O worker of its own,
    /// waking directly on `cancel` without idle polling.
    pub fn watch_with_cancel(
        &self,
        cancel: &crate::StreamCancel,
        changed: &mut dyn FnMut(Change),
    ) -> Result<(), Error> {
        let mut path = "/api/stream?kinds=agent.state,agent.changed,agent.restart,agent.browser.changed,run.changed,presence,resync,agent.place,agent.access".to_owned();
        if self.preview_browsers_listed() {
            path.push_str(",agent.preview_browser.changed");
        }
        self.watch_frames(&path, cancel, &mut |kind, data| {
            if let Some(change) = change(kind, data) {
                changed(change);
            }
        })
    }

    /// Follow this profile's push stream at `path` until `cancel` is stopped,
    /// delivering each complete SSE frame's kind and data to `frame`.
    pub(super) fn watch_frames(
        &self,
        path: &str,
        cancel: &crate::StreamCancel,
        frame: &mut dyn FnMut(&[u8], &[u8]),
    ) -> Result<(), Error> {
        let mut frames = Frames::default();
        local::stream_with_cancel(
            self.socket.to_str().ok_or(Error::Invalid)?,
            path,
            Some(&self.identity.profile_id),
            None,
            QUIET,
            cancel,
            &mut |bytes| frames.push(bytes, &mut |read| frame(read.kind, read.data)),
        )
        .map_err(stream_error)
    }
}

/// Map a stream open failure into [`Error`]: 404 means the service does not
/// implement this stream route (`Error::Unsupported`).
pub(super) fn stream_error(status: Option<u16>) -> Error {
    match status {
        Some(404) => Error::Unsupported,
        Some(status) => Error::Refused(status),
        None => Error::Unavailable,
    }
}

/// One whole frame of a stream.
pub(crate) struct Frame<'a> {
    pub(crate) kind: &'a [u8],
    /// Where the stream goes on after it; none when the frame does not say.
    pub(crate) id: Option<&'a [u8]>,
    /// Its data lines, joined.
    pub(crate) data: &'a [u8],
}

/// Server-Sent Events, read as far as each frame's kind, ID and data.
#[derive(Default)]
pub(crate) struct Frames {
    line: Vec<u8>,
    /// Of the frame being read, as in [`Frame`].
    kind: Vec<u8>,
    id: Option<Vec<u8>>,
    data: Vec<u8>,
}

impl Frames {
    /// Read more of the stream, calling `frame` with each whole frame.
    /// False when a line or a frame's data outgrows the limit.
    pub(crate) fn push(&mut self, bytes: &[u8], frame: &mut dyn FnMut(Frame)) -> bool {
        let mut rest = bytes;
        while !rest.is_empty() {
            if let Some(nl) = rest.iter().position(|&b| b == b'\n') {
                let ok = if self.line.is_empty() {
                    if nl > LINE_LIMIT {
                        return false;
                    }
                    self.read(&rest[..nl], frame)
                } else {
                    if self.line.len().saturating_add(nl) > LINE_LIMIT {
                        return false;
                    }
                    self.line.extend_from_slice(&rest[..nl]);
                    let mut line = std::mem::take(&mut self.line);
                    let ok = self.read(&line, frame);
                    line.clear();
                    self.line = line;
                    ok
                };
                if !ok {
                    return false;
                }
                rest = &rest[nl + 1..];
            } else {
                if self.line.len().saturating_add(rest.len()) > LINE_LIMIT {
                    return false;
                }
                self.line.extend_from_slice(rest);
                break;
            }
        }
        true
    }

    /// Read one line without its end; false when the frame's data outgrows
    /// the limit.
    fn read(&mut self, raw: &[u8], frame: &mut dyn FnMut(Frame)) -> bool {
        let line = raw.strip_suffix(b"\r").unwrap_or(raw);
        if line.is_empty() {
            // A blank line ends the frame.
            frame(Frame {
                kind: &self.kind,
                id: self.id.as_deref(),
                data: &self.data,
            });
            self.kind.clear();
            self.id = None;
            self.data.clear();
        } else if let Some(kind) = line.strip_prefix(b"event:") {
            self.kind.clear();
            self.kind.extend_from_slice(kind.trim_ascii());
        } else if let Some(id) = line.strip_prefix(b"id:") {
            self.id = Some(id.trim_ascii().to_vec());
        } else if let Some(data) = line.strip_prefix(b"data:") {
            let data = data.strip_prefix(b" ").unwrap_or(data);
            if !self.data.is_empty() {
                self.data.push(b'\n');
            }
            self.data.extend_from_slice(data);
            if self.data.len() > LINE_LIMIT {
                return false;
            }
        }
        true
    }
}

/// What a frame of `kind` with `data` changes; none for a kind that changes
/// nothing shown. A state or wait that can't be read asks for a read instead.
pub(super) fn change(kind: &[u8], data: &[u8]) -> Option<Change> {
    #[derive(Deserialize)]
    struct State {
        agent: String,
        registration_id: String,
        state: String,
        #[serde(default, deserialize_with = "lenient")]
        reason: Option<String>,
        #[serde(default, deserialize_with = "lenient")]
        since: Option<f64>,
        #[serde(default, deserialize_with = "issue")]
        current_issue: Option<Option<u64>>,
    }
    #[derive(Deserialize)]
    struct Waits {
        agent: String,
        registration_id: String,
        #[serde(default, deserialize_with = "lenient_object")]
        waiting: Option<Waiting>,
        #[serde(default)]
        background: Option<Box<RawValue>>,
        #[serde(default, deserialize_with = "lenient_object")]
        held_queue: Option<HeldQueue>,
        #[serde(default, deserialize_with = "lenient")]
        queued: Option<u64>,
    }
    #[derive(Deserialize)]
    struct BrowserChanged {
        agent: String,
        #[serde(flatten)]
        browser: crate::AgentBrowserLink,
    }
    #[derive(Deserialize)]
    struct RunChanged {
        // An array would decode as a run too.
        #[serde(deserialize_with = "lenient_object")]
        run: Option<Run>,
    }
    #[derive(Deserialize)]
    struct Restarted {
        id: u64,
        status: String,
    }
    let browser = |of: fn(String, crate::AgentBrowserLink) -> Change| {
        serde_json::from_slice::<BrowserChanged>(data)
            .ok()
            .filter(|changed| !changed.browser.session.is_empty())
            .map_or(Change::Read, |changed| of(changed.agent, changed.browser))
    };
    Some(match kind {
        b"hello" | b"resync" => Change::Read,
        b"agent.place" | b"agent.access" => Change::PlaceOrAccess,
        b"agent.restart" => whole::<Restarted>(data).map_or(Change::Read, |step| Change::Restart {
            id: step.id,
            under_way: step.status == "pending",
        }),
        // Whether a run in a state this app doesn't know has ended, only the
        // list of the active ones says. An ID that no read would take is not
        // kept for the next start either.
        b"run.changed" => whole::<RunChanged>(data)
            .and_then(|changed| changed.run)
            .filter(|run| run.is_active() || run.has_ended())
            .filter(|run| crate::is_lower_hex(&run.run_id, 32))
            .map_or(Change::Read, |run| Change::Run(Box::new(run))),
        b"agent.state" => {
            serde_json::from_slice::<State>(data).map_or(Change::Read, |state| Change::State {
                agent: state.agent,
                registration_id: state.registration_id,
                state: state.state,
                reason: state.reason,
                since: state.since,
                issue: state.current_issue,
            })
        }
        b"agent.changed" => {
            serde_json::from_slice::<Waits>(data).map_or(Change::Read, |waits| Change::Waits {
                agent: waits.agent,
                registration_id: waits.registration_id,
                waiting: waits.waiting,
                background: waits.background.and_then(|raw| Background::read(raw.get())),
                queue: waits.queued.map(|queued| (waits.held_queue, queued)),
            })
        }
        b"presence" => Presence::read(data).map_or(Change::Read, Change::Presence),
        b"agent.browser.changed" => browser(|agent, browser| Change::Browser { agent, browser }),
        b"agent.preview_browser.changed" => {
            browser(|agent, browser| Change::PreviewBrowser { agent, browser })
        }
        _ => return None,
    })
}

/// `data` as an answer of the API is read: an object, and not nested too deep.
fn whole<T: serde::de::DeserializeOwned>(data: &[u8]) -> Option<T> {
    if !within_depth(data) {
        return None;
    }
    std::str::from_utf8(data).ok().and_then(object)
}

/// A present `current_issue`: `null` is no issue, and a value that is not an
/// issue number reads as though the frame did not say.
fn issue<'de, D>(deserializer: D) -> Result<Option<Option<u64>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = <Box<RawValue> as Deserialize>::deserialize(deserializer)?;
    Ok(serde_json::from_str(raw.get()).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(chunks: &[&[u8]]) -> (Vec<Change>, bool) {
        let mut frames = Frames::default();
        let mut changes = Vec::new();
        let within = chunks.iter().all(|chunk| {
            frames.push(chunk, &mut |read| {
                changes.extend(change(read.kind, read.data))
            })
        });
        (changes, within)
    }

    #[test]
    fn a_new_place_and_a_changed_access_are_left_to_the_list() {
        for kind in ["agent.place", "agent.access"] {
            let data = br#"{"agent":"worker","revision":2}"#;
            let asks = Some(Change::PlaceOrAccess);
            assert_eq!(change(kind.as_bytes(), data), asks, "{kind}");
        }
    }

    /// A run whose end this app can't tell, or that can't be read, is left to
    /// the list.
    #[test]
    fn a_run_in_a_state_not_known_asks_for_a_read() {
        let run = |state: &str| {
            let data = include_str!("runs/fixtures/run-changed.json");
            let mut data: serde_json::Value = serde_json::from_str(data).unwrap();
            data["run"]["state"] = state.into();
            change(b"run.changed", data.to_string().as_bytes()).unwrap()
        };
        for state in [
            "queued",
            "running",
            "finished",
            "failed",
            "cancelled",
            "lost",
        ] {
            assert!(matches!(run(state), Change::Run(run) if run.state == state));
        }
        assert_eq!(run("paused"), Change::Read);
        // An array is not a run, though one would decode from it.
        let positional = br#"{"run":["0193a1b2c3d47e5f8a9b0c1d2e3f4a61",null,"builder","build","cargo build","finished"]}"#;
        let whole: serde_json::Value =
            serde_json::from_str(include_str!("runs/fixtures/run-changed.json")).unwrap();
        let held = serde_json::json!([whole["run"]]).to_string();
        // Nor is one nested deeper than the API's answers may be.
        let mut deep = whole.clone();
        deep["run"]["progress"] =
            (0..129).fold(serde_json::json!(0), |inner, _| serde_json::json!([inner]));
        let deep = deep.to_string();
        for data in [&b"{}"[..], positional, held.as_bytes(), deep.as_bytes()] {
            assert_eq!(change(b"run.changed", data), Some(Change::Read));
        }
    }

    /// The IDs of ended runs are kept on disk, where one that is no ID would take
    /// the place of the others.
    #[test]
    fn a_run_whose_id_is_none_asks_for_a_read() {
        let data = include_str!("runs/fixtures/run-changed.json");
        let data: serde_json::Value = serde_json::from_str(data).unwrap();
        for id in ["", "a\nb", &"A".repeat(32), &"a".repeat(4096)] {
            let mut data = data.clone();
            data["run"]["run_id"] = id.into();
            let read = change(b"run.changed", data.to_string().as_bytes());
            assert_eq!(read, Some(Change::Read), "{} characters", id.len());
        }
    }

    #[test]
    fn a_step_of_a_restart_says_whether_it_is_under_way() {
        let steps = |fixture: &str| -> Vec<(u64, bool)> {
            let events: Vec<serde_json::Value> = serde_json::from_str(fixture).unwrap();
            let steps = events.iter().map(|event| {
                let data = event["data"].to_string();
                match change(b"agent.restart", data.as_bytes()) {
                    Some(Change::Restart { id, under_way }) => (id, under_way),
                    other => panic!("{other:?}"),
                }
            });
            steps.collect()
        };
        let fresh = include_str!("runs/fixtures/stream-agent-restart-fresh.json");
        let under_way = (12, true);
        assert_eq!(
            steps(fresh),
            [under_way, under_way, under_way, under_way, (12, false)]
        );
        let failed = include_str!("runs/fixtures/stream-agent-restart-failed.json");
        assert_eq!(steps(failed), [(14, true), (14, false)]);
        for data in [&b"{}"[..], br#"[7,"pending"]"#] {
            assert_eq!(change(b"agent.restart", data), Some(Change::Read));
        }
    }

    #[test]
    fn the_services_fixtures_give_their_run_waits_and_queues() {
        let mut stream = String::new();
        for (kind, data) in [
            (
                "run.changed",
                include_str!("runs/fixtures/run-changed.json"),
            ),
            (
                "agent.changed",
                include_str!("runs/fixtures/agent-changed.json"),
            ),
            (
                "agent.changed",
                include_str!("runs/fixtures/agent-changed-held-queue.json"),
            ),
        ] {
            // One frame's data is one line of JSON.
            let data: serde_json::Value = serde_json::from_str(data).unwrap();
            stream.push_str(&format!("id: a:4\nevent: {kind}\ndata: {data}\n\n"));
        }
        let (changes, within) = read(&[stream.as_bytes()]);
        assert!(within);
        let Change::Run(run) = &changes[0] else {
            panic!("{changes:?}");
        };
        assert_eq!(
            (run.agent.as_deref(), run.state.as_str(), run.exit_code),
            (Some("builder"), "failed", Some(101))
        );
        let Change::Waits {
            agent,
            registration_id,
            waiting,
            background,
            queue,
        } = &changes[1]
        else {
            panic!("{changes:?}");
        };
        assert_eq!(
            (agent.as_str(), registration_id.as_str()),
            ("worker", "1234567890abcdef1234567890abcdef")
        );
        assert_eq!(
            waiting.as_ref().unwrap().on_agent.as_deref(),
            Some("reviewer")
        );
        assert_eq!(
            *background,
            Some(Background {
                running: 0,
                queued: 1,
                processes: 1
            })
        );
        assert_eq!(*queue, Some((None, 0)));
        let Change::Waits { queue, .. } = &changes[2] else {
            panic!("{changes:?}");
        };
        assert_eq!(
            *queue,
            Some((
                Some(HeldQueue {
                    reason: Some("uncertain_delivery".into())
                }),
                8
            ))
        );
    }

    #[test]
    fn lf_span_frames_match_byte_by_byte_across_chunk_sizes_and_limits() {
        let mut payload = Vec::new();
        for i in 0..50usize {
            if i % 5 == 0 {
                payload.extend_from_slice(b": keepalive comment\r\n");
            }
            if i % 3 == 0 {
                payload.extend_from_slice(b"event: ignored.first\r\nevent: agent.state\r\n");
                payload
                    .extend_from_slice(format!("data:\r\ndata: {{\"i\":{i}}}\r\n\r\n").as_bytes());
            } else {
                payload.extend_from_slice(
                    format!(
                        "id: a:{i}\nevent: agent.changed\ndata: line1-{i}\ndata: line2-{i}\n\n"
                    )
                    .as_bytes(),
                );
            }
        }
        type Whole = (Vec<u8>, Option<Vec<u8>>, Vec<u8>);
        let collect_chunked = |data: &[u8], chunk_size: usize| -> (Vec<Whole>, bool) {
            let mut frames = Frames::default();
            let mut out = Vec::new();
            let mut ok = true;
            for chunk in data.chunks(chunk_size) {
                if !frames.push(chunk, &mut |read| {
                    let id = read.id.map(<[u8]>::to_vec);
                    out.push((read.kind.to_vec(), id, read.data.to_vec()));
                }) {
                    ok = false;
                    break;
                }
            }
            (out, ok)
        };
        let (expected, ok) = collect_chunked(&payload, 1);
        assert!(ok);
        assert_eq!(expected.len(), 50);
        // A frame without an ID doesn't have the one before it.
        assert_eq!(expected[2].1.as_deref(), Some(&b"a:2"[..]));
        assert_eq!(expected[3].1, None);
        for &chunk_size in &[2, 7, 17, 64, 4096, 65536] {
            let (got, ok) = collect_chunked(&payload, chunk_size);
            assert!(ok, "chunk_size={chunk_size}");
            assert_eq!(got, expected, "chunk_size={chunk_size}");
        }

        // Exact LINE_LIMIT including trailing \r is accepted; LINE_LIMIT + 1 stops before next frame.
        let mut exact = b"data: ".to_vec();
        exact.resize(LINE_LIMIT - 1, b'a');
        exact.push(b'\r');
        exact.push(b'\n');
        exact.push(b'\n');
        let (out, ok) = collect_chunked(&exact, 65536);
        assert!(ok);
        assert_eq!(out.len(), 1);

        let mut over = b"data: ".to_vec();
        over.resize(LINE_LIMIT, b'a');
        over.push(b'\r');
        over.push(b'\n');
        over.extend_from_slice(b"\nevent: hello\ndata: {}\n\n");
        let (out, ok) = collect_chunked(&over, 65536);
        assert!(!ok);
        assert!(out.is_empty());
    }
}
