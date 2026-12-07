//! The panes of one control-mode connection, each kept as terminal state on a
//! terminal worker thread
//! (`ARCHITECTURE.md`).
//!
//! A reader thread reads the tmux client's output and decodes it. Each pane's
//! output goes, in order, to the terminal worker, which owns every
//! [`Terminal`] and copies the panes that changed into owned [`Screen`]s. At
//! most one update waits for the user interface. While it waits, the worker
//! keeps applying output. A pane that changes and is not in the waiting update
//! joins it at once; the next update holds every other pane that changed
//! meanwhile, so the user interface copies at most one update per frame.

mod control_writer;

use std::collections::VecDeque;
use std::io::{self, Read};
use std::path::Path;
use std::process::Child;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use agent_interface_term::{Screen, Terminal, input::Input};
use agent_interface_tmux::control::{Decoder, Message, PaneId};
use agent_interface_tmux::recovery::{Recovery, Reply, Snapshot, Step};

use crate::seed::Leftover;
use agent_interface_tmux::{command, layout};
use control_writer::{
    Control, ReplyOwner, SIZE_COMPLETE, WriteRequest, release_agent_size, write_commands,
};
use gpui::Rgba;

/// The most pane output the reader queues for the worker before it stops
/// reading, so a slow worker holds back tmux instead of growing a queue.
const QUEUE_LIMIT: usize = 4 * 1024 * 1024;

/// The most output a pane holds while its new snapshot waits; beyond this,
/// only a snapshot can show it.
const HELD_LIMIT: usize = 1024 * 1024;

/// How long geometry must stay quiet before a snapshot, matching the quiet
/// interval exercised by the resize fidelity harness.
const SETTLE: Duration = Duration::from_millis(100);
/// How long a failed pane recovery waits for the control client to exit
/// before it fails the panes. A pane whose session ends can take its tmux
/// server with it between a capture and the read of its buffers; the exit
/// then explains the failed read, and the output held so far is drawn.
const EXIT_WAIT: Duration = Duration::from_secs(2);

/// How much of the client's output the reader reads at a time.
const READ_SIZE: usize = 64 * 1024;

/// Maximum queued pane output drained in one worker batch before publishing a
/// frame, so bursts coalesce without starving UI frames during sustained load.
const OUTPUT_DRAIN_BUDGET: usize = 512 * 1024;

/// Keep send-keys arguments below tmux's parser stack limit.
const INPUT_CHUNK: usize = 1024;

/// Maximum bytes in one keyboard or clipboard operation.
pub(crate) const INPUT_LIMIT: usize = QUEUE_LIMIT;

/// A pane's place in its tmux window, in terminal cells.
pub use agent_interface_tmux::layout::Pane as PaneLayout;

/// The current visible rectangles and the screens changed since the previous update.
pub struct Update {
    /// Rectangles that match these screens.
    pub layout: Vec<PaneLayout>,
    /// The panes whose screen contents changed.
    pub screens: Vec<(PaneId, Screen)>,
}

/// The panes of one control-mode client, kept up to date in the background.
///
/// Dropping it detaches the client, waits for it to exit and stops its
/// threads. The tmux session keeps running.
pub struct Panes {
    shared: Arc<Shared>,
    control: Arc<Control>,
    input: Mutex<()>,
    source: Option<(u32, u32)>,
    client: Mutex<Child>,
    threads: Vec<JoinHandle<()>>,
}

type WakeCallback = Box<dyn Fn() + Send + 'static>;

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    wake: Mutex<Option<WakeCallback>>,
}

#[derive(Default)]
struct State {
    /// Pane output the worker has not applied yet, in the order tmux sent it.
    queue: VecDeque<Event>,
    /// Sequence number of the next event to be popped from `queue`.
    queue_head_seq: u64,
    /// Input encoding requests prioritised ahead of unrelated panes' output.
    urgent_inputs: VecDeque<UrgentInput>,
    /// The bytes in `queue` and `urgent_inputs`.
    queued: usize,
    /// Whether the reader thread is currently blocked on `QUEUE_LIMIT`.
    reader_waiting: bool,
    /// The update waiting for the user interface.
    update: Option<Update>,
    /// Screens the user interface no longer needs, for the worker to reuse.
    spare: Vec<Screen>,
    /// Whether the client has exited: the reader has queued everything it
    /// will.
    closed: bool,
    /// A hidden desktop tile can wait for a fresh snapshot until it is shown.
    hidden: bool,
    /// Showing a hidden tile requested a fresh copy of visible panes.
    reveal_refresh: bool,
    /// Pane recoveries started, for tests that count snapshots.
    #[cfg(test)]
    recoveries: usize,
    /// Worker screen-copy batches produced, for tests.
    #[cfg(test)]
    screen_copies: usize,
    /// Terminal membership-pruning passes run by the worker, for tests.
    #[cfg(test)]
    prunes: usize,
    /// Each pane's size in the worker's layout, for tests that wait for a
    /// resize to reach it.
    #[cfg(test)]
    sizes: Vec<(PaneId, u16, u16)>,
    /// Whether the panes are being dropped, so pending work is abandoned.
    cancelled: bool,
    /// The owned child has exited, after any ordered detach command.
    detached: bool,
    /// Whether the worker has stopped, after handing over every change, or
    /// because the panes are being dropped.
    finished: bool,
    failure: Option<String>,
    /// A pipe failure is reported without abandoning already queued output.
    transport_failure: Option<String>,
    gone: Vec<PaneId>,
    /// Last size queued for this client, retained when its view is hidden.
    declared_size: Option<(u16, u16)>,
    /// A profile agent should return to its session default when the tile leaves.
    agent_default: Option<(u16, u16)>,
    /// The default text and background colours tmux reports to each pane.
    colors: Option<Colors>,
    /// Whether the session's windows changed since they were last listed.
    windows_changed: bool,
}

/// Default text and background colours, as 8-bit RGB.
type Colors = ([u8; 3], [u8; 3]);

enum Event {
    Output(PaneId, Vec<u8>),
    Reply(Reply),
    Layout(layout::Change),
    /// The content-geometry subscription's reported value.
    Geometry(Vec<u8>),
    #[cfg(test)]
    Encode(InputRequest),
    Read(ReadRequest),
}

impl Event {
    fn size(&self) -> usize {
        match self {
            Self::Output(_, bytes) => bytes.len(),
            Self::Reply(reply) => reply.lines.iter().map(Vec::len).sum(),
            Self::Layout(change) => change.panes.len() * std::mem::size_of::<PaneLayout>(),
            Self::Geometry(value) => value.len(),
            #[cfg(test)]
            Self::Encode(request) => request.input.size() + std::mem::size_of::<InputRequest>(),
            Self::Read(_) => 0,
        }
    }
}

struct InputRequest {
    pane: PaneId,
    input: Input,
    reply: mpsc::Sender<Result<Vec<u8>, String>>,
    // An encoding timeout does not remove this request from the worker queue.
    // Keep its input charged until both the caller and worker release it.
    _reservation: Option<Arc<crate::view::InputReservation>>,
}

struct UrgentInput {
    /// Minimum `queue_head_seq` required before this input may encode, ensuring
    /// it never overtakes already-queued output for the same pane or a layout
    /// or geometry change.
    barrier_seq: u64,
    request: InputRequest,
}

impl State {
    fn push_urgent_input(&mut self, request: InputRequest) {
        let barrier_seq = self
            .queue
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, event)| match event {
                Event::Output(pane, _) if *pane == request.pane => {
                    Some(self.queue_head_seq + index as u64 + 1)
                }
                Event::Layout(_) | Event::Geometry(_) => {
                    Some(self.queue_head_seq + index as u64 + 1)
                }
                _ => None,
            })
            .unwrap_or(0);
        self.queued += request.input.size() + std::mem::size_of::<InputRequest>();
        self.urgent_inputs.push_back(UrgentInput {
            barrier_seq,
            request,
        });
    }

    fn has_ready_urgent_input(&self) -> bool {
        self.urgent_inputs.iter().enumerate().any(|(i, urgent)| {
            urgent.barrier_seq <= self.queue_head_seq
                && !self
                    .urgent_inputs
                    .iter()
                    .take(i)
                    .any(|earlier| earlier.request.pane == urgent.request.pane)
        })
    }

    fn pop_ready_urgent_input(&mut self) -> Option<InputRequest> {
        let index = self
            .urgent_inputs
            .iter()
            .enumerate()
            .find_map(|(i, urgent)| {
                let blocked_by_same_pane = self
                    .urgent_inputs
                    .iter()
                    .take(i)
                    .any(|earlier| earlier.request.pane == urgent.request.pane);
                (!blocked_by_same_pane && urgent.barrier_seq <= self.queue_head_seq).then_some(i)
            })?;
        let urgent = self.urgent_inputs.remove(index)?;
        let size = urgent.request.input.size() + std::mem::size_of::<InputRequest>();
        self.queued = self.queued.saturating_sub(size);
        Some(urgent.request)
    }
}

/// History rows of a pane, read in order with its output.
struct ReadRequest {
    pane: PaneId,
    rows: std::ops::Range<usize>,
    reply: mpsc::Sender<Result<Screen, String>>,
}

struct LivePane {
    terminal: Terminal,
    size: (u16, u16),
    offset: (u16, u16),
    // The engine's display copy cannot express tmux's logical margin cursor.
    // Keep it in capture-only mode rather than streaming into that copy.
    captured: bool,
    needs_capture: bool,
    recovery_deadline: Option<Instant>,
    // Set by a snapshot taken with tmux's parser in ground state, until the
    // pane's next output. tmux holds a partly received UTF-8 character there
    // without reporting it as pending, so that output can start inside one.
    expects_character_start: bool,
    /// Output since a resize made an otherwise current pane stale, while its
    /// new snapshot waits. If the client exits before that snapshot, it is
    /// drawn at the new size as the best final frame there is.
    held: Option<Vec<u8>>,
}

impl LivePane {
    fn restored(snapshot: Snapshot, scrollback: usize) -> Result<Self, String> {
        let size = (snapshot.state.width, snapshot.state.height);
        let offset = (snapshot.state.left, snapshot.state.top);
        let extended_keys_csi_u = snapshot.state.modes.extended_keys_csi_u.unwrap_or(false);
        let mut restore = crate::restore::into_restore(snapshot);
        let captured = restore.cursor.0 >= restore.width;
        let expects_character_start = restore.pending.is_empty();
        if captured {
            restore.cursor = (0, 0);
            restore.cursor_visible = false;
            restore.pending.clear();
        }
        let mut terminal = Terminal::restored(&restore, scrollback).map_err(|e| e.to_string())?;
        terminal.set_extended_keys_csi_u(extended_keys_csi_u);
        Ok(Self {
            size,
            offset,
            terminal,
            captured,
            needs_capture: false,
            recovery_deadline: None,
            expects_character_start,
            held: None,
        })
    }

    fn resume_after_recovery(
        &mut self,
        bytes: &[u8],
        deadline: Option<Instant>,
    ) -> Result<(), String> {
        self.output(bytes)?;
        // A snapshot with no pending output completes this recovery, including
        // an idle margin snapshot. Later output starts a fresh round trip.
        self.recovery_deadline = if self.needs_capture { deadline } else { None };
        Ok(())
    }

    fn output(&mut self, bytes: &[u8]) -> Result<(), String> {
        if let Some(&first) = bytes.first()
            && std::mem::take(&mut self.expects_character_start)
            && (0x80..0xc0).contains(&first)
        {
            // The snapshot missed the start of this character. Rebuild rather
            // than draw the rest as replacement characters, which would also
            // shift every later cell and cursor position.
            self.needs_capture = true;
        }
        if self.captured || self.needs_capture {
            self.needs_capture |= !bytes.is_empty();
            self.hold(bytes);
        } else {
            (_, self.needs_capture) = crate::stream::write_until_wrap(&mut self.terminal, bytes)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn hold(&mut self, bytes: &[u8]) {
        if let Some(held) = &mut self.held {
            if held.len() + bytes.len() > HELD_LIMIT {
                self.held = None;
            } else {
                held.extend_from_slice(bytes);
            }
        }
    }
}

struct WindowState {
    layout: layout::Change,
    terminals: Vec<(PaneId, LivePane)>,
    geometry_changed: bool,
    settle_at: Option<Instant>,
    /// Geometry alone made the view stale. New output or input needs the engine current.
    idle_resize: bool,
    /// While a geometry change waits to be published, a pane has been drawn
    /// at it, from a snapshot or from held output. A repeated geometry report
    /// keeps the rectangles, so it keeps this too.
    drawn_since_layout: bool,
    /// The desktop tile is hidden, so a read of a stale pane can wait for
    /// its snapshot. A shown tile's selection came from the current engine.
    hidden: bool,
    generation: u64,
    inputs: Vec<InputRequest>,
    /// History reads, each answered once its pane is current.
    reads: Vec<ReadRequest>,
    /// The colours last reported, and the panes they were reported to.
    reported: Option<(Colors, Vec<PaneId>)>,
}

impl WindowState {
    fn copy_screens(
        &mut self,
        panes: impl IntoIterator<Item = PaneId>,
        spare: &mut Vec<Screen>,
    ) -> Result<Vec<(PaneId, Screen)>, String> {
        copy_screens(panes, spare, |pane, screen| {
            let Some((_, terminal)) = self.terminals.iter_mut().find(|(id, _)| *id == pane) else {
                return Ok(false);
            };
            terminal
                .terminal
                .read_screen(screen)
                .map_err(|error| error.to_string())?;
            if terminal.captured {
                screen.clear_cursor();
            }
            Ok(true)
        })
    }

    fn encode_ready_inputs(&mut self, changed: &mut Vec<PaneId>) {
        self.inputs.retain(|request| {
            let terminal = self
                .terminals
                .iter_mut()
                .find(|(id, _)| *id == request.pane)
                .filter(|(id, _)| self.layout.panes.iter().any(|pane| pane.id == *id));
            if let Some((_, terminal)) = terminal {
                // Output received during recovery has not yet been applied.
                // Wait for its authoritative modes rather than guessing.
                if terminal.needs_capture {
                    return true;
                }
                if matches!(&request.input, Input::Paste(text) if text.contains(['\r', '\n']))
                    && terminal.terminal.modes().is_ok_and(|modes| modes.bracketed_paste.is_none())
                {
                    let _ = request.reply.send(Err("Multiline paste is unavailable until the terminal reports its paste mode; use a newer tmux server or wait for the shell to enable bracketed paste.".into()));
                    return false;
                }
                let before = terminal.terminal.scrolled_row();
                let result = terminal
                    .terminal
                    .encode_input(&request.input)
                    .map_err(|e| e.to_string());
                let after = terminal.terminal.scrolled_row();
                if before.ok() != after.ok() && !changed.contains(&request.pane) {
                    changed.push(request.pane);
                }
                let _ = request.reply.send(result);
            } else {
                let _ = request
                    .reply
                    .send(Err("The input pane is no longer visible".into()));
            }
            false
        });
    }

    /// Answer each history read whose pane is current. A pane waiting for its
    /// snapshot would answer from rows that snapshot is about to replace.
    fn serve_ready_reads(&mut self) {
        self.reads.retain(|request| {
            let visible = self.layout.panes.iter().any(|pane| pane.id == request.pane);
            let result = match self
                .terminals
                .iter_mut()
                .find(|(id, _)| *id == request.pane)
            {
                Some((_, terminal)) if self.hidden && visible && terminal.needs_capture => {
                    return true;
                }
                // A pane kept only for its recovery reply is no longer shown.
                Some((_, terminal)) if visible => {
                    let mut screen = Screen::default();
                    terminal
                        .terminal
                        .read_rows(request.rows.clone(), &mut screen)
                        .map(|()| screen)
                        .map_err(|error| error.to_string())
                }
                _ => Err("The pane is no longer visible".into()),
            };
            let _ = request.reply.send(result);
            false
        });
    }

    /// The commands that report `colors` to each visible pane that has not
    /// had them yet. tmux answers a program's colour query (OSC 10 and 11)
    /// with them; a control client otherwise leaves the answer black.
    fn unreported_colors(&mut self, colors: Colors) -> Vec<String> {
        let (current, reported) = self.reported.get_or_insert_with(|| (colors, Vec::new()));
        if *current != colors {
            *current = colors;
            reported.clear();
        }
        let mut lines = Vec::new();
        for pane in &self.layout.panes {
            if reported.contains(&pane.id) {
                continue;
            }
            reported.push(pane.id);
            for (code, [r, g, b]) in [(10, colors.0), (11, colors.1)] {
                lines.push(format!(
                    "refresh-client -r \"%{}:\\033]{code};rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}\\033\\\\\"\n",
                    pane.id.0
                ));
            }
        }
        lines
    }

    fn ready(&self) -> bool {
        !self.geometry_changed
            || self.layout.panes.iter().all(|pane| {
                self.terminals
                    .iter()
                    .any(|(id, terminal)| *id == pane.id && !terminal.needs_capture)
            })
    }

    /// Whether every pane was captured at the geometry and extended-key
    /// format in `value`, the content-geometry subscription's report:
    /// `%id/left/top/width/height;` for each pane, then `/format`.
    fn holds(&self, value: &[u8]) -> bool {
        let Some((panes, format)) = std::str::from_utf8(value)
            .ok()
            .and_then(|value| value.rsplit_once(";/"))
        else {
            return false;
        };
        let csi_u = format == "csi-u";
        let mut reported = 0;
        panes.split(';').all(|pane| {
            reported += 1;
            let mut fields = pane.split('/');
            let id = fields.next().and_then(|id| id.strip_prefix('%'));
            let mut number = || fields.next().and_then(|field| field.parse::<u16>().ok());
            let (Some(id), Some(left), Some(top), Some(width), Some(height)) =
                (id, number(), number(), number(), number())
            else {
                return false;
            };
            self.terminals.iter().any(|(pane, terminal)| {
                id.parse() == Ok(pane.0)
                    && !terminal.needs_capture
                    && terminal.size == (width, height)
                    && terminal.offset == (left, top)
                    && terminal.terminal.extended_keys_csi_u() == csi_u
            })
        }) && reported == self.layout.panes.len()
    }

    /// Once no snapshot can be taken, draw each pane that only a resize made
    /// stale at its new size, with the output it held. The result is close
    /// to tmux's but not verified, which is better than the previous size's
    /// frame without that output. With `every`, the other stale panes are
    /// drawn at their new size too, with the contents they have; otherwise
    /// they are left as they were.
    fn draw_held(&mut self, changed: &mut Vec<PaneId>, every: bool) -> Result<(), String> {
        for (id, terminal) in &mut self.terminals {
            let Some(rect) = self.layout.panes.iter().find(|pane| pane.id == *id) else {
                continue;
            };
            if !terminal.needs_capture {
                continue;
            }
            let held = terminal.held.take();
            if held.is_none() && !every {
                continue;
            }
            terminal
                .terminal
                .resize(rect.cols, rect.rows)
                .map_err(|e| e.to_string())?;
            if let Some(held) = held {
                terminal.terminal.write_tracked(&held);
                self.drawn_since_layout |= !held.is_empty();
            }
            terminal.size = (rect.cols, rect.rows);
            terminal.offset = (rect.left, rect.top);
            terminal.needs_capture = false;
            if !changed.contains(id) {
                changed.push(*id);
            }
        }
        Ok(())
    }

    fn change_layout(&mut self, change: layout::Change, scrollback: usize) -> Result<(), String> {
        let idle = self.terminals.iter().all(|(_, pane)| !pane.needs_capture);
        self.idle_resize |= idle;
        for pane in &change.panes {
            if let Some((_, terminal)) = self.terminals.iter_mut().find(|(id, _)| *id == pane.id) {
                // A pane current until now holds its output. A capture-only
                // engine is not streamed into, so it cannot draw held output.
                if !terminal.needs_capture && !terminal.captured {
                    terminal.held = Some(Vec::new());
                }
                terminal.needs_capture = true;
            } else {
                self.terminals.push((
                    pane.id,
                    LivePane {
                        terminal: Terminal::new(pane.cols, pane.rows, scrollback)
                            .map_err(|e| e.to_string())?,
                        size: (pane.cols, pane.rows),
                        offset: (pane.left, pane.top),
                        captured: false,
                        needs_capture: true,
                        recovery_deadline: None,
                        expects_character_start: false,
                        held: None,
                    },
                ));
            }
        }
        self.layout = change;
        self.generation += 1;
        self.geometry_changed = true;
        self.settle_at = Some(Instant::now() + SETTLE);
        Ok(())
    }
}

impl Panes {
    /// Starts keeping the panes in `layout` up to date from `client`, a
    /// control-mode client (`tmux -C`) with piped standard input and output,
    /// freshly attached with `-f no-output,ignore-size,new-layouts`. Its initial reply
    /// must not have been read. Requires a numbered server version >=3.4,
    /// refreshes visible membership on that connection,
    /// then captures existing contents before enabling
    /// live output; startup is bounded by a ten-second capture deadline.
    /// Each pane keeps about `scrollback` lines of history. `socket` is the
    /// server's socket, where a separate tmux client reads capture buffers.
    ///
    /// `wake` is called on the worker thread whenever an update is ready, and
    /// once more when the worker has finished.
    pub fn start(
        client: Child,
        socket: &Path,
        layout: &layout::Change,
        scrollback: usize,
        wake: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        Self::start_checked(client, socket, layout, None, scrollback, wake)
    }

    /// Starts a product connection whose selected window must still belong to
    /// the verified source session when capture begins on that client.
    pub fn start_in_session(
        client: Child,
        socket: &Path,
        layout: &layout::Change,
        session: u32,
        scrollback: usize,
        wake: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        Self::start_checked(client, socket, layout, Some(session), scrollback, wake)
    }

    fn start_checked(
        mut client: Child,
        socket: &Path,
        layout: &layout::Change,
        session: Option<u32>,
        scrollback: usize,
        wake: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        let seed =
            match crate::seed::attach(&mut client, socket, layout.window, session, scrollback) {
                Ok(seed) => seed,
                Err(error) => {
                    let _ = client.kill();
                    let _ = client.wait();
                    return Err(error);
                }
            };
        let crate::seed::Seed {
            stdin,
            stdout,
            decoder,
            snapshots,
            events,
            layout,
            buffers,
        } = seed;
        let prefix = format!("%layout-change @{} ", layout.window);
        let mut queue = VecDeque::new();
        let mut visible: Vec<_> = layout.panes.iter().map(|pane| pane.id).collect();
        let mut closed = false;
        let mut transport_failure = None;
        for event in events {
            match event {
                crate::seed::Event::Output(pane, bytes) if visible.contains(&pane) => {
                    queue.push_back(Event::Output(pane, bytes))
                }
                crate::seed::Event::Layout(line) if line.starts_with(prefix.as_bytes()) => {
                    match layout::parse(&line) {
                        Ok(change) => {
                            visible = change.panes.iter().map(|pane| pane.id).collect();
                            queue.push_back(Event::Layout(change));
                        }
                        Err(error) => {
                            let _ = client.kill();
                            let _ = client.wait();
                            return Err(io::Error::other(error));
                        }
                    }
                }
                crate::seed::Event::Exit(reason) => {
                    closed = true;
                    if !reason.is_empty() {
                        transport_failure = Some(format!(
                            "tmux disconnected: {}",
                            String::from_utf8_lossy(&reason)
                        ));
                    }
                }
                _ => {}
            }
        }
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                queued: queue.iter().map(Event::size).sum(),
                queue,
                closed,
                transport_failure,
                ..State::default()
            }),
            changed: Condvar::new(),
            wake: Mutex::new(Some(Box::new(wake))),
        });
        let (commands, requests) = mpsc::channel();
        // Should a thread fail to start, dropping `panes` stops what did.
        let mut panes = Self {
            shared,
            control: Arc::new(Control {
                commands,
                pending: Mutex::new(VecDeque::new()),
            }),
            input: Mutex::new(()),
            source: session.map(|session| (session, layout.window)),
            client: Mutex::new(client),
            threads: Vec::new(),
        };
        let writer = spawn("tmux writer", {
            let control = Arc::clone(&panes.control);
            let shared = Arc::clone(&panes.shared);
            move || write_commands(stdin, requests, &control, &shared, session)
        });
        match writer {
            Ok(writer) => panes.threads.push(writer),
            Err(error) => {
                let _ = panes
                    .client
                    .get_mut()
                    .unwrap_or_else(|e| e.into_inner())
                    .kill();
                return Err(error);
            }
        }
        let reader = spawn("tmux reader", {
            let shared = Arc::clone(&panes.shared);
            let window = layout.window;
            move || read(&shared, stdout, decoder, window, session, visible)
        });
        match reader {
            Ok(reader) => panes.threads.push(reader),
            Err(error) => {
                // Its output is closed unread, so the client might never exit.
                let _ = panes
                    .client
                    .get_mut()
                    .unwrap_or_else(|e| e.into_inner())
                    .kill();
                return Err(error);
            }
        }
        // tmux does not emit layout-change for every content-geometry change
        // (for example, switching top to bottom pane border status). Its format
        // subscriptions report these changes, at most once per second. Also
        // refresh the source server's extended-key format when it changes.
        // A complete snapshot can arrive with the client's exit. Keep that last
        // screen and reason without sending subscriptions to the exited client.
        if !closed {
            panes.control.send(&format!(
                "refresh-client -B 'content-geometry:@{}:#{{P:#{{pane_id}}/#{{pane_left}}/#{{pane_top}}/#{{pane_width}}/#{{pane_height}};}}/#{{extended-keys-format}}'\n",
                layout.window,
            ), ReplyOwner::GeometrySubscription)?;
            if session.is_some() {
                panes.control.send(
                    "refresh-client -B 'source-window::#{session_id}/#{W:#{window_id};}'\n",
                    ReplyOwner::SourceSubscription,
                )?;
                // Reports an added, removed, renamed or renumbered window, so
                // nothing has to list the session's windows on a timer.
                panes.control.send(
                    "refresh-client -B 'session-windows::#{W:#{window_id} #{window_index} #{window_name};}'\n",
                    ReplyOwner::SourceSubscription,
                )?;
            }
        }
        let (ready, initialized) = mpsc::channel();
        panes.threads.push(spawn("terminal worker", {
            let shared = Arc::clone(&panes.shared);
            let control = Arc::clone(&panes.control);
            move || {
                let wake = || shared.wake();
                work(
                    &shared,
                    &control,
                    &layout,
                    snapshots,
                    scrollback,
                    Some(&buffers),
                    &wake,
                    ready,
                )
            }
        })?);
        initialized
            .recv_timeout(crate::seed::TIMEOUT)
            .map_err(|error| io::Error::other(format!("initializing terminal worker: {error}")))?
            .map_err(io::Error::other)?;
        Ok(panes)
    }

    /// Continue draining the control stream while the desktop tile is hidden.
    /// Showing it discards any stale pre-hide update slot and wakes the worker
    /// to publish fresh current screens (or resume a deferred snapshot).
    pub(crate) fn set_visible(&self, visible: bool) {
        let mut state = self.shared.lock();
        let hidden = !visible;
        if state.hidden != hidden {
            state.hidden = hidden;
            if visible {
                if !state.closed && !state.finished {
                    if let Some(stale) = state.update.take() {
                        state
                            .spare
                            .extend(stale.screens.into_iter().map(|(_, screen)| screen));
                    }
                    state.reveal_refresh = true;
                }
                self.shared.changed.notify_all();
            }
        }
    }

    #[cfg(test)]
    fn recoveries(&self) -> usize {
        self.shared.lock().recoveries
    }

    #[cfg(test)]
    pub(crate) fn screen_copies(&self) -> usize {
        self.shared.lock().screen_copies
    }

    #[cfg(test)]
    fn prunes(&self) -> usize {
        self.shared.lock().prunes
    }

    /// Waits until the worker's layout gives `pane` this size.
    #[cfg(test)]
    fn wait_for_size(&self, pane: PaneId, size: (u16, u16)) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.shared.lock().sizes.contains(&(pane, size.0, size.1)) {
            assert!(Instant::now() < deadline, "the worker never saw {size:?}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Takes the waiting update, if there is one.
    pub fn take_update(&self) -> Option<Update> {
        let update = self.shared.lock().update.take();
        if update.is_some() {
            // The worker may have changes waiting for this slot.
            self.shared.changed.notify_all();
        }
        update
    }

    /// Gives back screens the user interface has replaced, so the worker can
    /// reuse their allocations.
    pub fn recycle(&self, screens: impl IntoIterator<Item = Screen>) {
        self.shared.lock().spare.extend(screens);
    }

    /// Sends `bytes` to `pane` as literal input.
    pub fn send_input(&self, pane: PaneId, bytes: &[u8]) -> io::Result<()> {
        // A whole input call stays ordered with respect to other input,
        // even when recovery commands run between its chunks.
        let _input = self.input.lock().unwrap_or_else(|e| e.into_inner());
        for chunk in bytes.chunks(INPUT_CHUNK) {
            {
                let state = self.shared.lock();
                if state.closed || state.cancelled {
                    return Err(io::Error::other("the control client has exited"));
                }
                if state.gone.contains(&pane) {
                    return Err(io::Error::other(format!("pane %{} has exited", pane.0)));
                }
                if let Some(failure) = state
                    .transport_failure
                    .as_deref()
                    .or(state.failure.as_deref())
                {
                    return Err(io::Error::other(failure));
                }
            }
            let line = match self.source {
                Some((session, window)) => {
                    command::send_bytes_in_session(session, window, pane, chunk)
                }
                None => command::send_bytes(pane, chunk),
            };
            if let Err(error) = self.control.send(&line, ReplyOwner::Input(pane)) {
                {
                    let mut state = self.shared.lock();
                    state
                        .transport_failure
                        .get_or_insert_with(|| format!("writing to control client: {error}"));
                }
                // A timed-out write may still be in the pipe. Kill this
                // connection before returning so it cannot deliver it later.
                if error.kind() == io::ErrorKind::TimedOut {
                    self.shared.lock().cancelled = true;
                    let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
                    let _ = client.kill();
                    let _ = client.wait();
                    drop(client);
                    self.shutdown();
                }
                return Err(error);
            }
        }
        Ok(())
    }

    /// Encode a key or paste using this pane's modes on its owning worker,
    /// then deliver it as one ordered input operation. Call off the UI thread.
    /// Recovery may delay encoding, bounded by the same capture deadline.
    pub(crate) fn send_reserved_input(
        &self,
        pane: PaneId,
        input: Input,
        reservation: Option<Arc<crate::view::InputReservation>>,
    ) -> io::Result<()> {
        if input.size() > INPUT_LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Input exceeds the 4 MiB queue limit",
            ));
        }
        let (reply, encoded) = mpsc::channel();
        let request = InputRequest {
            pane,
            input,
            reply,
            _reservation: reservation,
        };
        {
            let mut state = self.shared.lock();
            if state.closed || state.cancelled || state.finished || state.failure.is_some() {
                return Err(io::Error::other("Terminal connection is unavailable"));
            }
            state.push_urgent_input(request);
        }
        self.shared.changed.notify_all();
        let bytes = encoded
            .recv_timeout(crate::seed::TIMEOUT)
            .map_err(|error| io::Error::other(format!("Waiting for input encoding: {error}")))?
            .map_err(io::Error::other)?;
        self.send_input(pane, &bytes)
    }

    /// Reads `rows` of `pane`'s history, numbered as [`Screen::top`] numbers
    /// them, after the output already received. Call off the UI thread.
    pub fn read_rows(&self, pane: PaneId, rows: std::ops::Range<usize>) -> io::Result<Screen> {
        let (reply, read) = mpsc::channel();
        {
            let mut state = self.shared.lock();
            if state.closed || state.cancelled || state.finished || state.failure.is_some() {
                return Err(io::Error::other("Terminal connection is unavailable"));
            }
            state
                .queue
                .push_back(Event::Read(ReadRequest { pane, rows, reply }));
        }
        self.shared.changed.notify_all();
        read.recv_timeout(crate::seed::TIMEOUT)
            .map_err(|error| io::Error::other(format!("Waiting for terminal rows: {error}")))?
            .map_err(io::Error::other)
    }

    /// Setting an agent policy never changes tmux until the tile declares a size.
    pub(crate) fn set_agent_default(&self, size: Option<(u16, u16)>) -> bool {
        let mut state = self.shared.lock();
        let default = size.map(|(cols, rows)| (cols.max(80), rows));
        let changed = state.agent_default != default;
        state.agent_default = default;
        changed
    }

    /// Declares this client's size, as an ordinary tmux client in a terminal
    /// of `cols` by `rows` would. tmux then sizes the session's windows by its
    /// `window-size` option, counting this client from now on.
    pub fn set_size(&self, cols: u16, rows: u16) -> io::Result<()> {
        let mut state = self.shared.lock();
        // A shown tile reflows at its own width; only the release on hide or
        // close keeps an agent at least as wide as its session default.
        let size = (cols.max(1), rows.max(1));
        let command = format!("refresh-client -f '!ignore-size' -C {}x{}", size.0, size.1);
        let (line, owner) = match (state.agent_default, self.source) {
            (Some(_), Some((session, _))) => (
                format!("if-shell -F '#{{==:#{{session_id}},${session}}}' {{ {command} }}\n"),
                ReplyOwner::GuardedSize,
            ),
            _ => (format!("{command}\n"), ReplyOwner::Size),
        };
        self.control.send(&line, owner)?;
        state.declared_size = Some(size);
        Ok(())
    }

    /// Reports `foreground` and `background` to every pane, now and as panes
    /// appear, as the default colours a program asking its terminal gets.
    pub fn set_colors(&self, foreground: Rgba, background: Rgba) {
        let rgb = |color: Rgba| {
            [color.r, color.g, color.b]
                .map(|channel| (channel.clamp(0.0, 1.0) * 255.0).round() as u8)
        };
        self.shared.lock().colors = Some((rgb(foreground), rgb(background)));
        self.shared.changed.notify_all();
    }

    /// Keep the client connected without contributing to tmux window sizing.
    pub(crate) fn ignore_size(&self) -> io::Result<()> {
        let state = self.shared.lock();
        let Some(declared) = state.declared_size else {
            return Ok(());
        };
        let (line, owner) = match (state.agent_default, self.source) {
            (Some(size), Some((session, _))) => {
                (release_agent_size(session, size), ReplyOwner::GuardedSize)
            }
            _ => (
                format!(
                    "refresh-client -f ignore-size -C {}x{}\n",
                    declared.0, declared.1
                ),
                ReplyOwner::Size,
            ),
        };
        self.control.send(&line, owner)
    }

    #[cfg(test)]
    pub(crate) fn control_replies_drained(&self) -> bool {
        self.control
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    /// Returns a terminal recovery or input transport failure.
    pub fn failure(&self) -> Option<String> {
        let state = self.shared.lock();
        state
            .transport_failure
            .clone()
            .or_else(|| state.failure.clone())
    }

    /// Returns whether the client has exited, the worker has handed over
    /// every change its output made, and the last update has been taken.
    pub fn is_finished(&self) -> bool {
        let state = self.shared.lock();
        state.finished && state.update.is_none()
    }

    /// Returns whether the client has exited, whether or not its last
    /// update has been taken.
    pub(crate) fn closed(&self) -> bool {
        let state = self.shared.lock();
        state.closed || state.finished
    }

    /// Returns whether the session's windows changed since the last call.
    /// Only a client started in its session reports this.
    pub fn take_windows_changed(&self) -> bool {
        std::mem::take(&mut self.shared.lock().windows_changed)
    }

    /// Cancel before releasing the UI's reference: an input writer may hold
    /// another reference while blocked on this client's pipe. Only the owned
    /// control client is terminated if it cannot detach promptly.
    pub(crate) fn shutdown(&self) {
        self.shared.lock().cancelled = true;
        self.shared.changed.notify_all();
        let _ = self.control.commands.send(WriteRequest::Close);
        let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            match client.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                _ => {
                    let _ = client.kill();
                    let _ = client.wait();
                    break;
                }
            }
        }
        self.shared.lock().detached = true;
        self.shared.changed.notify_all();
    }
}

impl Drop for Panes {
    fn drop(&mut self) {
        // Closing standard input detaches the client, which then exits and
        // ends the reader with end of file.
        self.shutdown();
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        // A panicking thread leaves the state consistent: every change is a
        // single assignment or queue operation.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wait<'a>(&self, state: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        self.changed.wait(state).unwrap_or_else(|e| e.into_inner())
    }

    /// Invokes the UI wake callback, if registered. Always call after dropping
    /// the `state` lock so a callback that inspects `Panes` cannot deadlock.
    fn wake(&self) {
        if let Some(wake) = self.wake.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            wake();
        }
    }

    fn close(&self) {
        {
            self.lock().closed = true;
        }
        self.changed.notify_all();
        // Wake the UI unconditionally on EOF so a hidden view holding a stale
        // pre-hide update slot drains it and lets the worker publish its final
        // dirty frame and finish without waiting for a draw or timer.
        self.wake();
    }
}

fn spawn(name: &str, body: impl FnOnce() + Send + 'static) -> io::Result<JoinHandle<()>> {
    thread::Builder::new().name(name.to_owned()).spawn(body)
}

/// Reads and decodes the client's output, queueing each pane's output for the
/// worker, until the client exits.
fn read(
    shared: &Shared,
    mut stdout: impl Read,
    mut decoder: Decoder,
    window: u32,
    session: Option<u32>,
    mut visible: Vec<PaneId>,
) {
    let layout_prefix = format!("%layout-change @{window} ");
    let removed = format!("%unlinked-window-close @{window}");
    let mut buffer = vec![0; READ_SIZE];
    let mut batch: Vec<Event> = Vec::new();
    let mut reply = Reply::default();
    let mut from_client = false;
    loop {
        let read = match stdout.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                tracing::warn!(event = "control_transport_read_failed", window_id = window, error_kind = ?error.kind(), os_error = error.raw_os_error(), "Control transport read failed");
                shared
                    .lock()
                    .transport_failure
                    .get_or_insert_with(|| format!("reading from control client: {error}"));
                break;
            }
        };
        batch.clear();
        let mut exited = false;
        let decoded = decoder.decode(&buffer[..read], |message| match message {
            Message::Output { pane, data } if visible.contains(&pane) => match batch.last_mut() {
                Some(Event::Output(last, bytes)) if *last == pane => bytes.extend_from_slice(data),
                _ => batch.push(Event::Output(pane, data.to_vec())),
            },
            Message::Begin { flags, .. } => {
                reply = Reply::default();
                from_client = flags & 1 != 0;
            }
            Message::ReplyLine(line) if from_client => reply.lines.push(line.to_vec()),
            Message::End { .. } | Message::Error { .. } => {
                reply.ok = matches!(message, Message::End { .. });
                if from_client {
                    batch.push(Event::Reply(std::mem::take(&mut reply)));
                }
            }
            Message::Notification(line) if line.starts_with(layout_prefix.as_bytes()) => {
                match layout::parse(line) {
                    Ok(change) => {
                        visible = change.panes.iter().map(|pane| pane.id).collect();
                        batch.push(Event::Layout(change));
                    }
                    Err(error) => {
                        shared.lock().failure = Some(format!("invalid window layout: {error}"));
                        exited = true;
                    }
                }
            }
            Message::Notification(line)
                if line.starts_with(b"%subscription-changed content-geometry ") =>
            {
                let value = line
                    .windows(3)
                    .position(|part| part == b" : ")
                    .map_or(&[][..], |at| &line[at + 3..]);
                batch.push(Event::Geometry(value.to_vec()));
            }
            Message::Notification(line)
                if session.is_some()
                    && line.starts_with(b"%subscription-changed source-window ") =>
            {
                let value = std::str::from_utf8(line)
                    .ok()
                    .and_then(|line| line.split_once(" : "));
                let member = value
                    .and_then(|(_, value)| value.split_once('/'))
                    .is_some_and(|(source, windows)| {
                        source == format!("${}", session.unwrap())
                            && windows.split(';').any(|id| id == format!("@{window}"))
                    });
                if !member {
                    shared.lock().failure = Some("Selected window left the source session".into());
                    exited = true;
                }
            }
            Message::Notification(line)
                if line.starts_with(b"%subscription-changed session-windows ") =>
            {
                shared.lock().windows_changed = true;
            }
            Message::Notification(line) if line == b"%exit" || line.starts_with(b"%exit ") => {
                let reason = match line.strip_prefix(b"%exit ").unwrap_or_default() {
                    b"" => "unspecified",
                    b"detached" => "detached",
                    b"session ended" => "session_ended",
                    b"server exited" => "server_exited",
                    b"lost tty" => "lost_tty",
                    _ => "other",
                };
                tracing::debug!(
                    event = "control_client_exit",
                    window_id = window,
                    reason,
                    "Tmux control client exited"
                );
                if let Some(reason) = line.strip_prefix(b"%exit ").filter(|s| !s.is_empty()) {
                    shared.lock().transport_failure.get_or_insert_with(|| {
                        format!("tmux disconnected: {}", String::from_utf8_lossy(reason))
                    });
                }
                exited = true;
            }
            Message::Notification(line) if line == removed.as_bytes() => {
                shared.lock().failure = Some("Selected window left the source session".into());
                exited = true;
            }
            _ => {}
        });
        if let Err(error) = decoded {
            tracing::warn!(
                event = "control_decode_failed",
                window_id = window,
                "Control output decoding failed"
            );
            shared
                .lock()
                .transport_failure
                .get_or_insert_with(|| format!("decoding control client output: {error}"));
            exited = true;
        }
        let size: usize = batch.iter().map(Event::size).sum();
        let has_events = !batch.is_empty();
        let mut state = shared.lock();
        if state.queued > QUEUE_LIMIT && !state.cancelled && !state.finished {
            state.reader_waiting = true;
            while state.queued > QUEUE_LIMIT && !state.cancelled && !state.finished {
                state = shared.wait(state);
            }
            state.reader_waiting = false;
        }
        // Nothing takes output once the worker has stopped.
        if state.cancelled || state.finished {
            break;
        }
        state.queued += size;
        for event in batch.drain(..) {
            if let Event::Output(pane, bytes) = event {
                // Coalesce consecutive output for the same pane directly into
                // the tail event unless an urgent input is anchored to it or
                // the coalesced event would exceed the worker drain budget.
                if state.urgent_inputs.is_empty()
                    && let Some(Event::Output(last, tail)) = state.queue.back_mut()
                    && *last == pane
                    && tail.len() + bytes.len() <= OUTPUT_DRAIN_BUDGET
                {
                    tail.extend_from_slice(&bytes);
                    continue;
                }
                state.queue.push_back(Event::Output(pane, bytes));
            } else {
                state.queue.push_back(event);
            }
        }
        drop(state);
        if has_events || exited {
            shared.changed.notify_all();
        }
        if exited {
            break;
        }
    }
    shared.close();
    // A control client exits only once its output has been read: one whose
    // output is closed while it still has some to write stays attached and
    // keeps its server running (tmux 3.7c). So read to the end, discarding.
    while matches!(stdout.read(&mut buffer), Ok(read) if read > 0) {}
}

/// Applies queued output to each pane's terminal and publishes updates, until
/// the client has exited and the queue is empty.
/// The worker. With `buffers`, the server's socket, recovery captures into
/// buffers read there.
#[allow(clippy::too_many_arguments)]
fn work(
    shared: &Shared,
    control: &Control,
    layout: &layout::Change,
    mut snapshots: Vec<Snapshot>,
    scrollback: usize,
    buffers: Option<&Path>,
    wake: &dyn Fn(),
    ready: mpsc::Sender<Result<(), String>>,
) {
    // Engine handles are not `Send`, so they are made on this thread.
    let terminals: Result<Vec<_>, _> = layout
        .panes
        .iter()
        .map(|pane| {
            let index = snapshots
                .iter()
                .position(|snapshot| snapshot.pane == pane.id)
                .ok_or_else(|| format!("no initial snapshot for pane %{}", pane.id.0))?;
            LivePane::restored(snapshots.swap_remove(index), scrollback)
                .map(|terminal| (pane.id, terminal))
        })
        .collect();
    let terminals = match terminals {
        Ok(terminals) => terminals,
        Err(error) => {
            shared.lock().finished = true;
            shared.changed.notify_all();
            let _ = ready.send(Err(error));
            wake();
            return;
        }
    };
    drop(snapshots);
    let mut window = WindowState {
        layout: layout.clone(),
        terminals,
        geometry_changed: false,
        settle_at: None,
        idle_resize: false,
        drawn_since_layout: false,
        hidden: false,
        generation: 0,
        inputs: Vec::new(),
        reads: Vec::new(),
        reported: None,
    };
    let _ = ready.send(Ok(()));
    let mut recovering: Option<(Recovery, Instant, u64, Leftover)> = None;
    let mut capture_unavailable = false;
    let mut changed: Vec<PaneId> = layout.panes.iter().map(|pane| pane.id).collect();
    let mut drain_buf: Vec<(PaneId, Vec<u8>)> = Vec::new();
    let mut drained_since_publish: usize = 0;
    let mut state = shared.lock();
    let mut hidden = state.hidden;
    window.hidden = hidden;
    loop {
        if state.cancelled || state.failure.is_some() {
            break;
        }
        let mut wake_reader = false;
        while let Some(request) = state.pop_ready_urgent_input() {
            window.idle_resize = false;
            window.inputs.push(request);
            wake_reader |= state.reader_waiting && state.queued <= QUEUE_LIMIT;
        }
        if !window.inputs.is_empty() {
            drop(state);
            if wake_reader {
                shared.changed.notify_all();
            }
            window.encode_ready_inputs(&mut changed);
            state = shared.lock();
        } else if wake_reader {
            drop(state);
            shared.changed.notify_all();
            state = shared.lock();
        }
        if !window.reads.is_empty() {
            drop(state);
            window.serve_ready_reads();
            state = shared.lock();
        }
        if hidden
            && !state.hidden
            && window.idle_resize
            && window
                .terminals
                .iter()
                .any(|(_, terminal)| terminal.needs_capture)
        {
            // The first paint after showing declares the tile's size. Wait
            // for the resize it may cause, so one snapshot serves both.
            window.settle_at = Some(Instant::now() + SETTLE);
        }
        hidden = state.hidden;
        window.hidden = hidden;
        if std::mem::take(&mut state.reveal_refresh) {
            for pane in &window.layout.panes {
                let ready = window
                    .terminals
                    .iter()
                    .any(|(id, terminal)| *id == pane.id && !terminal.needs_capture);
                if ready && !changed.contains(&pane.id) {
                    changed.push(pane.id);
                }
            }
        }
        if let Some(colors) = state.colors {
            let lines = window.unreported_colors(colors);
            if !lines.is_empty() {
                drop(state);
                for line in lines {
                    // A failed write is reported by the writer.
                    let _ = control.send(&line, ReplyOwner::Colors);
                }
                state = shared.lock();
            }
        }
        if state.closed
            && state.queue.is_empty()
            && state.urgent_inputs.is_empty()
            && recovering.is_none()
            && !window.ready()
        {
            let mut drawn = window.draw_held(&mut changed, false);
            if drawn.is_ok() && capture_unavailable && window.drawn_since_layout && !window.ready()
            {
                // A pane is drawn at the new size from its snapshot or its
                // final output. Draw the panes no capture can redraw there
                // too, with the contents they have, so that frame is shown.
                drawn = window.draw_held(&mut changed, true);
            }
            if let Err(error) = drawn {
                state.failure = Some(error);
                break;
            }
            if capture_unavailable && !window.ready() {
                // The new geometry cannot be verified without another capture.
                // Preserve the previous display and report transport failure.
                changed.clear();
            }
        }
        if window
            .settle_at
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            window.settle_at = None;
        }
        // An ongoing recovery chain goes first, against its original
        // deadline. Then waiting input or a history read: its caller has one
        // deadline however many other panes are stale.
        let stale = |pane: &PaneId| {
            window
                .layout
                .panes
                .iter()
                .any(|visible| visible.id == *pane)
                && window
                    .terminals
                    .iter()
                    .any(|(id, terminal)| id == pane && terminal.needs_capture)
        };
        let wanted = window
            .terminals
            .iter()
            .filter(|(_, terminal)| terminal.recovery_deadline.is_some())
            .map(|(pane, _)| *pane)
            .chain(window.inputs.iter().map(|request| request.pane))
            .chain(window.reads.iter().map(|request| request.pane))
            .find(stale);
        if !capture_unavailable
            && window.settle_at.is_none()
            && recovering.is_none()
            && let Some((pane, terminal)) = window.terminals.iter_mut().find(|(pane, terminal)| {
                wanted.is_none_or(|wanted| wanted == *pane)
                    && terminal.needs_capture
                    // An exited client answers no capture: held output is
                    // drawn instead once the queue is drained.
                    && !(state.closed && terminal.held.is_some())
                    // Finish an ongoing chain against its original deadline.
                    // Queued input and the final update also need current state.
                    && (!state.hidden
                        || !window.idle_resize
                        || state.closed
                        || !window.inputs.is_empty()
                        || terminal.recovery_deadline.is_some())
                    && window
                        .layout
                        .panes
                        .iter()
                        .any(|visible| visible.id == *pane)
            })
        {
            let prefix = buffers.map(|_| agent_interface_tmux::buffers::prefix());
            let (recovery, line) = Recovery::start(*pane, scrollback, prefix);
            #[cfg(test)]
            {
                state.recoveries += 1;
            }
            let leftover = buffers.map_or_else(Leftover::default, |socket| {
                Leftover::new(socket, recovery.buffers())
            });
            let deadline = *terminal
                .recovery_deadline
                .get_or_insert_with(|| Instant::now() + crate::seed::TIMEOUT);
            drop(state);
            let sent = control.send(&line, ReplyOwner::Recovery);
            state = shared.lock();
            if let Err(error) = sent {
                if state.transport_failure.is_some() {
                    capture_unavailable = true;
                    // The final frame is decided at the top of the loop.
                    continue;
                }
                state.failure = Some(error.to_string());
                break;
            } else {
                recovering = Some((recovery, deadline, window.generation, leftover));
            }
        }
        if !state.closed
            && recovering
                .as_ref()
                .is_some_and(|(_, deadline, _, _)| Instant::now() >= *deadline)
        {
            state.failure = Some("timed out recovering the pane".into());
            break;
        }
        if !window.geometry_changed
            && let Some(joining) = joining(&state, &changed)
        {
            // A pane that changed after the waiting update was made, and is
            // not in it, joins it now, so that a quiet pane's change, such as
            // a key's echo, does not wait a frame behind a busy neighbour.
            let mut spare = std::mem::take(&mut state.spare);
            drop(state);
            let copies = window.copy_screens(joining.iter().copied(), &mut spare);
            state = shared.lock();
            let copies = match copies {
                Ok(copies) => copies,
                Err(error) => {
                    state.spare.extend(spare);
                    state.failure = Some(error);
                    break;
                }
            };
            #[cfg(test)]
            let copied = !copies.is_empty();
            if let Some(waiting) = state.update.as_mut() {
                changed.retain(|pane| !joining.contains(pane));
                waiting.screens.extend(copies);
                #[cfg(test)]
                if copied {
                    state.screen_copies += 1;
                }
            } else {
                // Taken meanwhile: the panes stay changed, and the next
                // update carries them.
                spare.extend(copies.into_iter().map(|(_, screen)| screen));
            }
            state.spare.extend(spare);
        } else if !state.cancelled
            && matches!(state.queue.front(), Some(Event::Output(..)))
            && !state.has_ready_urgent_input()
            && (state.update.is_some() || drained_since_publish < OUTPUT_DRAIN_BUDGET)
        {
            drain_buf.clear();
            let budget = if state.update.is_some() {
                OUTPUT_DRAIN_BUDGET
            } else {
                OUTPUT_DRAIN_BUDGET.saturating_sub(drained_since_publish)
            };
            let mut batch_bytes = 0usize;
            while matches!(state.queue.front(), Some(Event::Output(..)))
                && !state.has_ready_urgent_input()
                && (drain_buf.is_empty() || batch_bytes < budget)
            {
                let Some(Event::Output(pane, bytes)) = state.queue.pop_front() else {
                    break;
                };
                state.queue_head_seq += 1;
                let len = bytes.len();
                state.queued = state.queued.saturating_sub(len);
                batch_bytes += len;
                drain_buf.push((pane, bytes));
            }
            if state.update.is_none() {
                drained_since_publish = drained_since_publish.saturating_add(batch_bytes);
            }
            let wake_reader = state.reader_waiting && state.queued <= QUEUE_LIMIT;
            drop(state);
            if wake_reader {
                shared.changed.notify_all();
            }
            let (next_state, fatal) = drain_output_batch(
                shared,
                &mut drain_buf,
                &mut window,
                &mut recovering,
                &mut capture_unavailable,
                &mut changed,
                |pane, bytes, window, recovering, changed| {
                    apply(
                        Event::Output(pane, bytes),
                        window,
                        recovering,
                        control,
                        scrollback,
                        changed,
                    )
                    .map(|_| ())
                },
            );
            state = next_state;
            if fatal {
                break;
            }
        } else if (!changed.is_empty() || window.geometry_changed)
            && state.update.is_none()
            && !state.cancelled
            && window.ready()
        {
            let mut spare = std::mem::take(&mut state.spare);
            drop(state);
            let update = window.copy_screens(changed.drain(..), &mut spare);
            state = shared.lock();
            state.spare.extend(spare);
            let update = match update {
                Ok(update) => update,
                Err(error) => {
                    state.failure = Some(error);
                    break;
                }
            };
            #[cfg(test)]
            if !update.is_empty() {
                state.screen_copies += 1;
            }
            state.update = Some(Update {
                layout: published_layout(&window),
                screens: update,
            });
            window.geometry_changed = false;
            window.drawn_since_layout = false;
            drained_since_publish = 0;
            drop(state);
            wake();
            state = shared.lock();
        } else if !state.cancelled
            && let Some(event) = state.queue.pop_front()
        {
            state.queue_head_seq += 1;
            state.queued = state.queued.saturating_sub(event.size());
            let wake_reader = state.reader_waiting && state.queued <= QUEUE_LIMIT;
            drop(state);
            if wake_reader {
                shared.changed.notify_all();
            }
            let layout_event =
                matches!(&event, Event::Layout(change) if change.window == window.layout.window);
            let had_recovery = recovering.is_some();
            let result = apply(
                event,
                &mut window,
                &mut recovering,
                control,
                scrollback,
                &mut changed,
            );
            state = shared.lock();
            #[cfg(test)]
            {
                state.sizes = (window.layout.panes.iter())
                    .map(|pane| (pane.id, pane.cols, pane.rows))
                    .collect();
            }
            let missing_retired = matches!(result, Ok(Some(_)));
            match result {
                Ok(Some(pane)) => {
                    window.layout.panes.retain(|rect| rect.id != pane);
                    window.geometry_changed = true;
                    changed = window.layout.panes.iter().map(|rect| rect.id).collect();
                    if !state.gone.contains(&pane) {
                        state.gone.push(pane);
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    let (next_state, fatal) = handle_apply_error(
                        shared,
                        state,
                        error,
                        had_recovery,
                        &mut capture_unavailable,
                        &mut recovering,
                    );
                    state = next_state;
                    if fatal {
                        break;
                    }
                }
            }
            if layout_event || missing_retired || (had_recovery && recovering.is_none()) {
                let protected = recovering.as_ref().map(|(r, _, _, _)| r.pane());
                prune_terminals(&mut window, protected);
                #[cfg(test)]
                {
                    state.prunes += 1;
                }
            }
        } else if state.cancelled
            || (state.closed
                && state.queue.is_empty()
                && state.urgent_inputs.is_empty()
                && changed.is_empty()
                && recovering.is_none())
        {
            // Once the client has exited, the last changes still wait for the
            // user interface to take the update before them.
            state.finished = true;
            drop(state);
            wake();
            return;
        } else if let Some((_, deadline, _, _)) = &recovering {
            if state.closed {
                state
                    .transport_failure
                    .get_or_insert_with(|| "control client exited during pane recovery".into());
                capture_unavailable = true;
                recovering = None;
                prune_terminals(&mut window, None);
                #[cfg(test)]
                {
                    state.prunes += 1;
                }
                continue;
            }
            state = shared
                .changed
                .wait_timeout(state, deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        } else if let Some(deadline) = window.settle_at {
            state = shared
                .changed
                .wait_timeout(state, deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        } else {
            state = shared.wait(state);
        }
    }
    // Stopped by cancellation or failure: release the reader and every
    // waiting input or history request, which nothing will now answer.
    state.finished = true;
    state.queue.clear();
    state.urgent_inputs.clear();
    state.queued = 0;
    drop(state);
    shared.changed.notify_all();
    wake();
}

/// Applies every drained output chunk in `drain_buf` without dropping
/// remaining elements when a non-fatal recovery transport error occurs.
/// Returns `(locked_state, fatal)`.
#[allow(clippy::too_many_arguments)]
fn drain_output_batch<'a>(
    shared: &'a Shared,
    drain_buf: &mut Vec<(PaneId, Vec<u8>)>,
    window: &mut WindowState,
    recovering: &mut Option<(Recovery, Instant, u64, Leftover)>,
    capture_unavailable: &mut bool,
    changed: &mut Vec<PaneId>,
    mut apply_output: impl FnMut(
        PaneId,
        Vec<u8>,
        &mut WindowState,
        &mut Option<(Recovery, Instant, u64, Leftover)>,
        &mut Vec<PaneId>,
    ) -> Result<(), String>,
) -> (MutexGuard<'a, State>, bool) {
    let mut had_recovery = recovering.is_some();
    for (pane, bytes) in drain_buf.drain(..) {
        if let Err(error) = apply_output(pane, bytes, window, recovering, changed) {
            let (locked, fatal) = handle_apply_error(
                shared,
                shared.lock(),
                error,
                had_recovery,
                capture_unavailable,
                recovering,
            );
            if fatal {
                return (locked, true);
            }
            if had_recovery && recovering.is_none() {
                prune_terminals(window, None);
                #[cfg(test)]
                {
                    let mut locked = locked;
                    locked.prunes += 1;
                    drop(locked);
                }
                #[cfg(not(test))]
                drop(locked);
                had_recovery = false;
            } else {
                drop(locked);
            }
        }
    }
    #[allow(unused_mut)]
    let mut state = shared.lock();
    if had_recovery && recovering.is_none() {
        prune_terminals(window, None);
        #[cfg(test)]
        {
            state.prunes += 1;
        }
    }
    (state, false)
}

/// Handle an error returned by `apply(...)` during either single-event or
/// batched output draining. Returns `(state, fatal)`.
fn handle_apply_error<'a>(
    shared: &'a Shared,
    mut state: MutexGuard<'a, State>,
    error: String,
    had_recovery: bool,
    capture_unavailable: &mut bool,
    recovering: &mut Option<(Recovery, Instant, u64, Leftover)>,
) -> (MutexGuard<'a, State>, bool) {
    if had_recovery && state.transport_failure.is_none() {
        let until = Instant::now() + EXIT_WAIT;
        while !state.closed && Instant::now() < until {
            state = shared
                .changed
                .wait_timeout(state, until.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        if state.closed {
            state
                .transport_failure
                .get_or_insert_with(|| "control client exited during pane recovery".into());
        }
    }
    if state.transport_failure.is_some() {
        // Recovery can no longer issue commands, but other
        // panes may still have valid final output queued.
        *capture_unavailable = true;
        *recovering = None;
        (state, false)
    } else {
        state.failure = Some(error);
        (state, true)
    }
}

/// Build the ordered published layout from visible rectangles and retained
/// terminal geometry, trying the same slot first (O(1) when aligned) and
/// indexing terminals once for very large layouts.
fn published_layout(window: &WindowState) -> Vec<PaneLayout> {
    if window.terminals.len() <= 128 {
        return window
            .layout
            .panes
            .iter()
            .enumerate()
            .filter_map(|(index, pane)| {
                let (_, terminal) = window
                    .terminals
                    .get(index)
                    .filter(|(id, _)| *id == pane.id)
                    .or_else(|| window.terminals.iter().find(|(id, _)| *id == pane.id))?;
                Some(PaneLayout {
                    id: pane.id,
                    left: terminal.offset.0,
                    top: terminal.offset.1,
                    cols: terminal.size.0,
                    rows: terminal.size.1,
                })
            })
            .collect();
    }
    let mut geometry = std::collections::HashMap::with_capacity(window.terminals.len());
    for (id, terminal) in &window.terminals {
        geometry
            .entry(*id)
            .or_insert((terminal.offset, terminal.size));
    }
    window
        .layout
        .panes
        .iter()
        .filter_map(|pane| {
            let &(offset, size) = geometry.get(&pane.id)?;
            Some(PaneLayout {
                id: pane.id,
                left: offset.0,
                top: offset.1,
                cols: size.0,
                rows: size.1,
            })
        })
        .collect()
}

/// Retain only terminals in the visible layout or currently protected by an
/// active recovery.
fn prune_terminals(window: &mut WindowState, protected: Option<PaneId>) {
    if window.layout.panes.len() <= 8 {
        window.terminals.retain(|(id, _)| {
            window.layout.panes.iter().any(|p| p.id == *id) || protected == Some(*id)
        });
    } else {
        let visible: std::collections::HashSet<PaneId> =
            window.layout.panes.iter().map(|p| p.id).collect();
        window
            .terminals
            .retain(|(id, _)| visible.contains(id) || protected == Some(*id));
    }
}

fn apply(
    event: Event,
    window: &mut WindowState,
    recovering: &mut Option<(Recovery, Instant, u64, Leftover)>,
    control: &Control,
    scrollback: usize,
    changed: &mut Vec<PaneId>,
) -> Result<Option<PaneId>, String> {
    let terminals = &mut window.terminals;
    match event {
        #[cfg(test)]
        Event::Encode(request) => {
            window.idle_resize = false;
            window.inputs.push(request);
        }
        Event::Read(request) => {
            window.idle_resize = false;
            window.reads.push(request);
            window.serve_ready_reads();
        }
        Event::Layout(change) => {
            if change.window == window.layout.window {
                window.drawn_since_layout = false;
                window.change_layout(change, scrollback)?;
                *changed = window.layout.panes.iter().map(|pane| pane.id).collect();
            }
        }
        Event::Geometry(value) => {
            // tmux reports a subscription's first value although nothing
            // changed, and repeats a layout change the panes already hold.
            if !window.holds(&value) {
                window.change_layout(window.layout.clone(), scrollback)?;
                *changed = window.layout.panes.iter().map(|pane| pane.id).collect();
            }
        }
        Event::Output(pane, bytes) => {
            if std::mem::take(&mut window.idle_resize)
                && window.settle_at.is_none()
                && recovering.is_none()
                && terminals
                    .iter()
                    .any(|(_, terminal)| terminal.held.is_some())
            {
                // A session that is ending prints its last output just before
                // its client exits, which then answers no snapshot. Wait one
                // quiet interval, so its held output is drawn instead.
                window.settle_at = Some(Instant::now() + SETTLE);
            }
            if let Some((recovery, _, _, _)) = recovering.as_mut()
                && recovery.pane() == pane
            {
                recovery.output(&bytes);
                // Kept too in case the client exits before the snapshot.
                if let Some((_, terminal)) = terminals.iter_mut().find(|(id, _)| *id == pane) {
                    terminal.hold(&bytes);
                }
                return Ok(None);
            }
            if let Some((_, terminal)) = terminals.iter_mut().find(|(id, _)| *id == pane) {
                terminal.output(&bytes)?;
                if terminal.needs_capture {
                    changed.retain(|id| *id != pane);
                } else if !changed.contains(&pane) {
                    changed.push(pane);
                }
            }
        }
        Event::Reply(reply) => {
            let mut pending = control.pending.lock().unwrap_or_else(|e| e.into_inner());
            match pending.front() {
                Some(ReplyOwner::Input(pane)) => {
                    let pane = *pane;
                    pending.pop_front();
                    if missing_pane(&reply, pane) {
                        terminals.retain(|(id, _)| *id != pane);
                        changed.retain(|id| *id != pane);
                        return Ok(Some(pane));
                    }
                    if !reply.ok {
                        let text = reply
                            .lines
                            .iter()
                            .map(|line| String::from_utf8_lossy(line))
                            .collect::<Vec<_>>()
                            .join("; ");
                        return Err(format!("tmux rejected pane input: {text}"));
                    }
                }
                Some(ReplyOwner::GeometrySubscription) => {
                    pending.pop_front();
                    if !reply.ok {
                        return Err("tmux rejected the content geometry subscription".into());
                    }
                }
                Some(ReplyOwner::SourceSubscription) => {
                    pending.pop_front();
                    if !reply.ok {
                        return Err("tmux rejected the source window subscription".into());
                    }
                }
                // A rejected size leaves the window as it was; the view scales.
                // tmux before 3.5 rejects colour reports; programs then see
                // its default answer.
                Some(ReplyOwner::GuardedSize) => {
                    if reply.ok
                        && reply.lines.len() == 1
                        && reply.lines[0] == SIZE_COMPLETE.as_bytes()
                    {
                        pending.pop_front();
                    }
                }
                Some(ReplyOwner::Size | ReplyOwner::Colors) => {
                    pending.pop_front();
                }
                Some(ReplyOwner::Recovery) => {
                    let (recovery, deadline, generation, leftover) =
                        recovering.as_mut().ok_or("reply without a pane recovery")?;
                    let pane = recovery.pane();
                    let missing = missing_pane(&reply, pane);
                    let mut step = recovery.reply(reply).map_err(|e| e.to_string())?;
                    let read = matches!(step, Step::Read(_));
                    if let Step::Read(listed) = step {
                        // The line is done. Reading its buffers runs another
                        // tmux client, which input must not wait behind.
                        pending.pop_front();
                        drop(pending);
                        let contents = leftover
                            .take(&listed, *deadline)
                            .map_err(|e| e.to_string())?;
                        step = recovery.captured(contents).map_err(|e| e.to_string())?;
                        pending = control.pending.lock().unwrap_or_else(|e| e.into_inner());
                    }
                    match step {
                        Step::Wait => {}
                        Step::Send(line) => {
                            pending.pop_front();
                            control
                                .send(&line, ReplyOwner::Recovery)
                                .map_err(|e| e.to_string())?;
                        }
                        Step::Read(_) => return Err("pane recovery read its buffers twice".into()),
                        Step::Done(rebuilt) => {
                            if !read {
                                pending.pop_front();
                            }
                            let pane = rebuilt.snapshot.pane;
                            let (_, terminal) = terminals
                                .iter_mut()
                                .find(|(id, _)| *id == pane)
                                .ok_or("recovery completed for an unknown pane")?;
                            let deadline = terminal.recovery_deadline;
                            let geometry = (terminal.size, terminal.offset);
                            let scrolled = terminal
                                .terminal
                                .scrolled_row()
                                .map_err(|e| e.to_string())?;
                            let mut restored = LivePane::restored(rebuilt.snapshot, scrollback)?;
                            restored
                                .terminal
                                .invalidate_history_after(&terminal.terminal);
                            restored
                                .terminal
                                .inherit_pointer_gestures(&terminal.terminal);
                            *terminal = restored;
                            // A snapshot can observe an option-only resize before
                            // its once-per-second subscription notification. Do
                            // not join this screen to an older waiting rectangle.
                            window.geometry_changed |= geometry != (terminal.size, terminal.offset);
                            terminal.resume_after_recovery(&rebuilt.output, deadline)?;
                            if let Some(row) = scrolled {
                                terminal.terminal.restore_scrolled_row(row);
                            }
                            if *generation != window.generation {
                                terminal.needs_capture = true;
                                terminal.recovery_deadline = deadline;
                            }
                            if terminal.needs_capture {
                                changed.retain(|id| *id != pane);
                            } else {
                                window.drawn_since_layout |= window.geometry_changed;
                                if !changed.contains(&pane) {
                                    changed.push(pane);
                                }
                            }
                            *recovering = None;
                        }
                        Step::Failed if missing => {
                            pending.pop_front();
                            terminals.retain(|(id, _)| *id != pane);
                            changed.retain(|id| *id != pane);
                            *recovering = None;
                            return Ok(Some(pane));
                        }
                        Step::Failed => return Err("tmux pane recovery command failed".into()),
                    }
                }
                None => return Err("unexpected control command reply".into()),
            }
        }
    }
    Ok(None)
}

fn missing_pane(reply: &Reply, pane: PaneId) -> bool {
    !reply.ok
        && reply
            .lines
            .iter()
            .any(|line| line == format!("can't find pane: %{}", pane.0).as_bytes())
}

// A frame is published only if every requested copy succeeded. A failed copy
// may have modified its spare, but never replaces the UI's last complete frame.
fn copy_screens(
    panes: impl IntoIterator<Item = PaneId>,
    spare: &mut Vec<Screen>,
    mut copy: impl FnMut(PaneId, &mut Screen) -> Result<bool, String>,
) -> Result<Vec<(PaneId, Screen)>, String> {
    let panes = panes.into_iter();
    let mut screens = Vec::with_capacity(panes.size_hint().0);
    for pane in panes {
        let mut screen = spare.pop().unwrap_or_default();
        match copy(pane, &mut screen) {
            Ok(true) => screens.push((pane, screen)),
            Ok(false) => spare.push(screen),
            Err(error) => return Err(format!("Could not refresh pane %{}: {error}", pane.0)),
        }
    }
    Ok(screens)
}

/// Returns the panes in `changed` that the waiting update does not hold, or
/// `None` when there are none, no update waits or the panes are being dropped.
fn joining(state: &State, changed: &[PaneId]) -> Option<Vec<PaneId>> {
    let waiting = state.update.as_ref().filter(|_| !state.cancelled)?;
    let absent: Vec<PaneId> = changed
        .iter()
        .copied()
        .filter(|pane| !waiting.screens.iter().any(|(id, _)| id == pane))
        .collect();
    (!absent.is_empty()).then_some(absent)
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use agent_interface_test_support::TmuxServer;

    use super::*;

    #[test]
    fn screen_copy_failure_never_returns_a_partial_update() {
        for failed in [PaneId(1), PaneId(2)] {
            let mut spare = vec![Screen::default(), Screen::default()];
            let result = copy_screens([PaneId(1), PaneId(2)], &mut spare, |pane, screen| {
                screen.clear(10, 2);
                if pane == failed {
                    Err("copy failed".into())
                } else {
                    Ok(true)
                }
            });
            assert_eq!(
                result.unwrap_err(),
                format!("Could not refresh pane %{}: copy failed", failed.0)
            );
        }
        let screens = copy_screens([PaneId(1)], &mut Vec::new(), |_, screen| {
            screen.clear(10, 2);
            Ok(true)
        })
        .unwrap();
        assert_eq!(screens[0].1.cols(), 10);
    }

    #[test]
    fn capture_only_screens_do_not_publish_a_placeholder_cursor() {
        let mut window = WindowState {
            layout: layout::Change {
                window: 0,
                panes: vec![],
            },
            terminals: vec![(
                PaneId(1),
                LivePane {
                    terminal: Terminal::new(10, 2, 0).unwrap(),
                    size: (10, 2),
                    offset: (0, 0),
                    captured: false,
                    needs_capture: false,
                    recovery_deadline: None,
                    expects_character_start: false,
                    held: None,
                },
            )],
            geometry_changed: false,
            settle_at: None,
            idle_resize: false,
            drawn_since_layout: false,
            hidden: false,
            generation: 0,
            inputs: vec![],
            reads: vec![],
            reported: None,
        };
        let mut spare = vec![];
        let screens = window.copy_screens([PaneId(1)], &mut spare).unwrap();
        assert!(screens[0].1.cursor_in_viewport());
        window.terminals[0].1.captured = true;
        let screens = window.copy_screens([PaneId(1)], &mut spare).unwrap();
        assert!(!screens[0].1.cursor_in_viewport());
        assert!(!screens[0].1.cursor().visible);
    }

    #[test]
    fn held_output_is_drawn_at_the_new_size_when_no_snapshot_can_be_taken() {
        let live = |held: Option<&[u8]>| LivePane {
            terminal: Terminal::new(10, 2, 0).unwrap(),
            size: (10, 2),
            offset: (0, 0),
            captured: false,
            needs_capture: true,
            recovery_deadline: None,
            expects_character_start: false,
            held: held.map(<[u8]>::to_vec),
        };
        let rect = |id| layout::Pane {
            id: PaneId(id),
            left: 0,
            top: 0,
            cols: 20,
            rows: 3,
        };
        let mut window = WindowState {
            layout: layout::Change {
                window: 0,
                panes: vec![rect(1), rect(2)],
            },
            terminals: vec![
                (PaneId(1), live(Some(b"final"))),
                // Stale for another reason: its old frame stays as it was.
                (PaneId(2), live(None)),
            ],
            geometry_changed: true,
            settle_at: None,
            idle_resize: false,
            drawn_since_layout: false,
            hidden: false,
            generation: 0,
            inputs: vec![],
            reads: vec![],
            reported: None,
        };
        let mut changed = vec![];
        window.draw_held(&mut changed, false).unwrap();
        assert!(window.drawn_since_layout);
        assert_eq!(changed, [PaneId(1)]);
        let (_, drawn) = &window.terminals[0];
        assert_eq!((drawn.size, drawn.needs_capture), ((20, 3), false));
        let screens = window.copy_screens([PaneId(1)], &mut vec![]).unwrap();
        let screen = &screens[0].1;
        let row: String = (0..screen.cols())
            .filter_map(|col| screen.cell(0, col).map(|(text, _)| text.to_owned()))
            .collect();
        assert!(row.starts_with("final"), "{row:?}");
        assert!(window.terminals[1].1.needs_capture);
    }

    #[test]
    fn a_subscription_value_the_panes_already_hold_needs_no_recapture() {
        let pane = PaneLayout {
            id: PaneId(1),
            cols: 10,
            rows: 2,
            left: 0,
            top: 1,
        };
        let mut window = WindowState {
            layout: layout::Change {
                window: 0,
                panes: vec![pane],
            },
            terminals: vec![(
                PaneId(1),
                LivePane {
                    terminal: Terminal::new(10, 2, 0).unwrap(),
                    size: (10, 2),
                    offset: (0, 1),
                    captured: false,
                    needs_capture: false,
                    recovery_deadline: None,
                    expects_character_start: false,
                    held: None,
                },
            )],
            geometry_changed: false,
            settle_at: None,
            idle_resize: false,
            drawn_since_layout: false,
            hidden: false,
            generation: 0,
            inputs: vec![],
            reads: vec![],
            reported: None,
        };
        assert!(window.holds(b"%1/0/1/10/2;/xterm"));
        assert!(window.holds(b"%1/0/1/10/2;/"));
        // A moved pane, another format, another pane set or a malformed value.
        assert!(!window.holds(b"%1/0/0/10/3;/xterm"));
        assert!(!window.holds(b"%1/0/1/10/2;/csi-u"));
        assert!(!window.holds(b"%1/0/1/10/2;%2/0/4/10/2;/xterm"));
        assert!(!window.holds(b"%2/0/1/10/2;/xterm"));
        assert!(!window.holds(b""));
        window.terminals[0].1.needs_capture = true;
        assert!(!window.holds(b"%1/0/1/10/2;/xterm"));
    }

    #[test]
    fn shutdown_unblocks_a_stopped_clients_writer_without_stopping_its_session() {
        let server = TmuxServer::start().unwrap();
        let layout = layout(&server);
        let client = server
            .control(&[
                "attach-session",
                "-f",
                "no-output,ignore-size,new-layouts",
                "-t",
                TmuxServer::SESSION,
            ])
            .unwrap();
        let pid = client.id();
        let panes =
            Arc::new(Panes::start(client, &server.socket().unwrap(), &layout, 100, || {}).unwrap());
        assert!(
            std::process::Command::new("kill")
                .args(["-STOP", &pid.to_string()])
                .status()
                .unwrap()
                .success()
        );
        let sending = Arc::clone(&panes);
        let pane = layout.panes[0].id;
        let (done, received) = mpsc::channel();
        let writer = thread::spawn(move || {
            let result = sending.send_input(pane, &vec![b'x'; 256 * 1024]);
            let _ = done.send(result);
        });
        assert!(received.recv_timeout(Duration::from_millis(100)).is_err());
        panes.shutdown();
        assert!(
            received
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .is_err()
        );
        writer.join().unwrap();
        drop(panes);
        server
            .run(&["has-session", "-t", TmuxServer::SESSION])
            .unwrap();
    }

    #[test]
    fn a_timed_out_input_terminates_its_client_before_returning() {
        let server = TmuxServer::start().unwrap();
        let layout = layout(&server);
        let (mut panes, _woken) = start_panes(&server, &layout);
        // Hold the command before acknowledgement, independent of the OS
        // pipe capacity or the server resuming a stopped control client.
        let (commands, _pending) = mpsc::channel();
        let original = std::mem::replace(
            &mut panes.control,
            Arc::new(Control {
                commands,
                pending: Mutex::new(VecDeque::new()),
            }),
        );
        let pane = layout.panes[0].id;
        let error = panes.send_input(pane, b"timed-out input").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(panes.client.lock().unwrap().try_wait().unwrap().is_some());
        assert!(panes.failure().unwrap().contains("timed out writing"));
        assert!(panes.send_input(pane, b"later").is_err());
        // Let Drop signal the real writer as well as the held test queue.
        panes.control = original;
        server
            .run(&["has-session", "-t", TmuxServer::SESSION])
            .unwrap();
    }

    #[test]
    fn reader_queues_only_selected_window_output_in_layout_order() {
        let shared = Shared {
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
            wake: Mutex::new(None),
        };
        let wire = b"%output %8 hidden\n%output %1 first\n%layout-change @0 abcd,80x24,0,0,2 abcd,80x24,0,0,2 *\n%output %1 removed\n%output %2 second\n";
        read(
            &shared,
            wire.as_slice(),
            Decoder::new(),
            0,
            None,
            vec![PaneId(1)],
        );
        let state = shared.lock();
        assert_eq!(state.queue.len(), 3);
        assert!(matches!(state.queue[0], Event::Output(PaneId(1), ref bytes) if bytes == b"first"));
        assert!(matches!(state.queue[1], Event::Layout(_)));
        assert!(
            matches!(state.queue[2], Event::Output(PaneId(2), ref bytes) if bytes == b"second")
        );
    }

    #[test]
    fn reader_keeps_exit_and_decode_reasons_and_preceding_output() {
        for (wire, reason) in [
            (
                "%output %1 final\n%exit too far behind\n",
                "tmux disconnected: too far behind",
            ),
            (
                "%output %1 final\n%output invalid\n",
                "decoding control client output: malformed control-mode line: %output without a pane",
            ),
        ] {
            let shared = Shared {
                state: Mutex::new(State::default()),
                changed: Condvar::new(),
                wake: Mutex::new(None),
            };
            read(
                &shared,
                wire.as_bytes(),
                Decoder::new(),
                0,
                None,
                vec![PaneId(1)],
            );
            let state = shared.lock();
            assert_eq!(state.transport_failure.as_deref(), Some(reason));
            assert!(state.closed);
            assert!(
                matches!(state.queue.front(), Some(Event::Output(PaneId(1), bytes)) if bytes == b"final")
            );
        }
    }

    #[test]
    fn reader_retries_interruption_and_reports_io_failure() {
        struct InterruptedThenFailed(bool);
        impl Read for InterruptedThenFailed {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                if std::mem::take(&mut self.0) {
                    Err(io::ErrorKind::Interrupted.into())
                } else {
                    Err(io::Error::other("fixture read failed"))
                }
            }
        }
        let shared = Shared {
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
            wake: Mutex::new(None),
        };
        read(
            &shared,
            InterruptedThenFailed(true),
            Decoder::new(),
            0,
            None,
            vec![],
        );
        assert_eq!(
            shared.lock().transport_failure.as_deref(),
            Some("reading from control client: fixture read failed")
        );
    }

    #[test]
    fn reader_stops_waiting_for_room_once_the_worker_has_stopped() {
        let shared = Shared {
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
            wake: Mutex::new(None),
        };
        shared.lock().queued = QUEUE_LIMIT + 1;
        thread::scope(|scope| {
            let reader = scope.spawn(|| {
                read(
                    &shared,
                    &b"%sessions-changed\n"[..],
                    Decoder::new(),
                    0,
                    None,
                    vec![],
                )
            });
            thread::sleep(Duration::from_millis(50));
            assert!(!reader.is_finished(), "the queue is full");
            shared.lock().finished = true;
            shared.changed.notify_all();
            let deadline = Instant::now() + Duration::from_secs(5);
            while !reader.is_finished() {
                assert!(Instant::now() < deadline, "the reader is still waiting");
                thread::sleep(Duration::from_millis(10));
            }
        });
        assert!(shared.lock().closed);
    }

    #[test]
    fn reader_notes_a_change_of_the_sessions_windows() {
        let shared = Shared {
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
            wake: Mutex::new(None),
        };
        read(
            &shared,
            &b"%subscription-changed session-windows $1 - - - : @1 0 main;\n"[..],
            Decoder::new(),
            1,
            Some(1),
            vec![],
        );
        assert!(shared.lock().windows_changed);
    }

    #[test]
    fn successful_recovery_does_not_lend_its_deadline_to_the_next_margin() {
        let expired = Instant::now() - Duration::from_secs(1);
        let mut terminal = LivePane {
            terminal: Terminal::new(80, 24, 0).unwrap(),
            size: (80, 24),
            offset: (0, 0),
            captured: false,
            needs_capture: false,
            recovery_deadline: None,
            expects_character_start: false,
            held: None,
        };
        terminal
            .resume_after_recovery(b"restored\r\n", Some(expired))
            .unwrap();
        assert_eq!(terminal.recovery_deadline, None);
        // A new full-width row followed by a backspace, already queued or
        // newly received, gets a fresh deadline when the worker starts its
        // recovery.
        terminal
            .output(&[[b'x'; 80].as_slice(), b"\x08"].concat())
            .unwrap();
        assert!(terminal.needs_capture);
        assert_eq!(terminal.recovery_deadline, None);
        terminal
            .resume_after_recovery(b"more", Some(expired))
            .unwrap();
        assert_eq!(terminal.recovery_deadline, Some(expired));
    }

    #[test]
    fn output_that_starts_inside_a_character_after_a_snapshot_is_rebuilt() {
        let pane = |expects_character_start| LivePane {
            terminal: Terminal::new(80, 24, 0).unwrap(),
            size: (80, 24),
            offset: (0, 0),
            captured: false,
            needs_capture: false,
            recovery_deadline: None,
            expects_character_start,
            held: None,
        };
        // The last two bytes of a box-drawing line, U+2500, whose first byte
        // tmux's parser held when the snapshot was taken.
        let mut split = pane(true);
        split.output(b"\x94\x80rest").unwrap();
        assert!(split.needs_capture);
        assert_eq!(split.terminal.cursor().unwrap(), (0, 0));
        // Only the first output after the snapshot is checked.
        let mut whole = pane(true);
        whole.output(b"").unwrap();
        whole.output("\u{2500}".as_bytes()).unwrap();
        whole.output(b"\x80").unwrap();
        assert!(!whole.needs_capture);
    }

    #[test]
    fn writer_failure_is_reported_without_discarding_queued_output() {
        // A client whose input is gone. A real socket or pipe would depend on
        // no other test's process holding a copy of its other end.
        struct Closed;
        impl Write for Closed {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let stdin = Closed;
        // The request goes through a sender dropped before the writer runs,
        // so a write that unexpectedly succeeds ends the loop instead of
        // waiting for a next request for ever.
        let (commands, requests) = mpsc::channel();
        let control = Control {
            commands: mpsc::channel().0,
            pending: Mutex::new(VecDeque::new()),
        };
        let shared = Shared {
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
            wake: Mutex::new(None),
        };
        shared
            .lock()
            .queue
            .push_back(Event::Output(PaneId(1), b"last frame".to_vec()));
        let (sent, received) = mpsc::channel();
        commands
            .send(WriteRequest::Command {
                line: "send-keys\n".into(),
                owner: ReplyOwner::Input(PaneId(1)),
                sent: Some(sent),
            })
            .unwrap();
        drop(commands);
        write_commands(stdin, requests, &control, &shared, None);
        assert!(received.recv().unwrap().is_err());
        let state = shared.lock();
        assert!(
            state
                .transport_failure
                .as_ref()
                .unwrap()
                .contains("writing to control client")
        );
        assert!(
            state.failure.is_none(),
            "the worker must still drain output"
        );
        assert_eq!(state.queue.len(), 1);
        assert!(!state.finished);
    }

    #[test]
    fn failed_recovery_write_still_drains_a_neighbors_final_output() {
        drains_after_writer_loss(false);
    }

    #[test]
    fn exit_during_recovery_publishes_a_neighbors_last_waiting_frame() {
        drains_after_writer_loss(true);
    }

    fn drains_after_writer_loss(in_flight: bool) {
        let server = TmuxServer::start().unwrap();
        server
            .run(&["split-window", "-h", "-t", TmuxServer::SESSION])
            .unwrap();
        let layout = layout(&server);
        let mut client = server
            .control(&[
                "attach-session",
                "-f",
                "no-output,ignore-size,new-layouts",
                "-t",
                TmuxServer::SESSION,
            ])
            .unwrap();
        let seed = crate::seed::attach(
            &mut client,
            &server.socket().unwrap(),
            layout.window,
            None,
            100,
        )
        .unwrap();
        let snapshots = seed.snapshots.clone();
        let mut margin_snapshot = snapshots[0].clone();
        margin_snapshot.state.cursor.0 = margin_snapshot.state.width;
        let mut idle_margin = LivePane::restored(margin_snapshot, 100).unwrap();
        idle_margin
            .resume_after_recovery(b"", Some(Instant::now() - Duration::from_secs(1)))
            .unwrap();
        assert_eq!(idle_margin.recovery_deadline, None);
        idle_margin.output(b"later").unwrap();
        assert!(idle_margin.needs_capture);
        assert_eq!(idle_margin.recovery_deadline, None);
        drop(seed);
        client.kill().unwrap();
        client.wait().unwrap();
        // A full-width line and a backspace, which needs a capture there.
        let mut margin = b"\x1b[2J\x1b[H".to_vec();
        margin.extend(vec![b'x'; usize::from(layout.panes[0].cols)]);
        margin.push(0x08);
        let mut probe = Terminal::new(layout.panes[0].cols, layout.panes[0].rows, 0).unwrap();
        assert!(
            crate::stream::write_until_wrap(&mut probe, &margin)
                .unwrap()
                .1
        );
        let shared = Shared {
            state: Mutex::new(State {
                queue: VecDeque::from([
                    Event::Output(layout.panes[0].id, margin.clone()),
                    Event::Output(layout.panes[1].id, b"\x1b[2J\x1b[HFINAL".to_vec()),
                ]),
                queued: margin.len() + 12,
                closed: true,
                transport_failure: Some("writing to control client: Broken pipe".into()),
                ..State::default()
            }),
            changed: Condvar::new(),
            wake: Mutex::new(None),
        };
        let (commands, requests) = mpsc::channel();
        let _requests = in_flight.then_some(requests);
        let control = Control {
            commands,
            pending: Mutex::new(VecDeque::new()),
        };
        let seen = Mutex::new(Vec::new());
        let hold_first = std::sync::atomic::AtomicBool::new(in_flight);
        let wake = || {
            if hold_first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            if let Some(update) = shared.lock().update.take() {
                seen.lock().unwrap().extend(update.screens);
            }
        };
        let (ready, _) = mpsc::channel();
        thread::scope(|scope| {
            if in_flight {
                scope.spawn(|| {
                    // Simulate a UI that has not yet drawn its waiting frame
                    // when the connection exits during recovery.
                    thread::sleep(Duration::from_millis(100));
                    if let Some(update) = shared.lock().update.take() {
                        seen.lock().unwrap().extend(update.screens);
                    }
                    shared.changed.notify_all();
                });
            }
            work(
                &shared, &control, &layout, snapshots, 100, None, &wake, ready,
            );
        });
        let seen = seen.lock().unwrap();
        let (_, screen) = seen
            .iter()
            .rev()
            .find(|(id, _)| *id == layout.panes[1].id)
            .unwrap();
        let text: String = (0..5).map(|col| screen.cell(0, col).unwrap().0).collect();
        assert_eq!(text, "FINAL");
        let state = shared.lock();
        assert!(state.finished);
        assert!(state.queue.is_empty());
        assert!(
            state
                .transport_failure
                .as_ref()
                .unwrap()
                .contains("Broken pipe")
        );
        assert!(state.failure.is_none());
    }

    #[test]
    fn final_output_survives_a_neighbor_that_cannot_be_recovered() {
        final_frame_beside_an_unrecoverable_pane(true);
    }

    #[test]
    fn without_final_output_an_unrecoverable_resize_keeps_the_previous_frame() {
        final_frame_beside_an_unrecoverable_pane(false);
    }

    fn final_frame_beside_an_unrecoverable_pane(output: bool) {
        let server = TmuxServer::start().unwrap();
        server
            .run(&["split-window", "-h", "-t", TmuxServer::SESSION])
            .unwrap();
        let layout = layout(&server);
        let mut client = server
            .control(&[
                "attach-session",
                "-f",
                "no-output,ignore-size,new-layouts",
                "-t",
                TmuxServer::SESSION,
            ])
            .unwrap();
        let seed = crate::seed::attach(
            &mut client,
            &server.socket().unwrap(),
            layout.window,
            None,
            100,
        )
        .unwrap();
        let mut snapshots = seed.snapshots.clone();
        drop(seed);
        client.kill().unwrap();
        client.wait().unwrap();
        // The first pane's cursor is in the margin, so it is capture-only and
        // holds no output through a resize: only a snapshot can redraw it.
        let margin = (snapshots.iter_mut())
            .find(|snapshot| snapshot.pane == layout.panes[0].id)
            .unwrap();
        margin.state.cursor.0 = margin.state.width;
        let mut resized = layout.clone();
        for pane in &mut resized.panes {
            pane.rows += 4;
        }
        let last = layout.panes[1].id;
        let mut queue = VecDeque::from([Event::Layout(resized.clone())]);
        if output {
            queue.push_back(Event::Output(last, b"\x1b[2J\x1b[HFINAL".to_vec()));
        }
        // A hidden tile whose client has exited and can take no snapshot.
        let shared = Shared {
            state: Mutex::new(State {
                queued: queue.iter().map(Event::size).sum(),
                queue,
                closed: true,
                hidden: true,
                transport_failure: Some("writing to control client: Broken pipe".into()),
                ..State::default()
            }),
            changed: Condvar::new(),
            wake: Mutex::new(None),
        };
        let (commands, _) = mpsc::channel();
        let control = Control {
            commands,
            pending: Mutex::new(VecDeque::new()),
        };
        let seen = Mutex::new(Vec::new());
        let wake = || {
            if let Some(update) = shared.lock().update.take() {
                seen.lock().unwrap().push(update);
            }
        };
        let (ready, _) = mpsc::channel();
        work(
            &shared, &control, &layout, snapshots, 100, None, &wake, ready,
        );
        let seen = seen.lock().unwrap();
        let update = seen.last().unwrap();
        if output {
            assert_eq!(update.layout, resized.panes);
            let (_, screen) = update.screens.iter().find(|(id, _)| *id == last).unwrap();
            let text: String = (0..5).map(|col| screen.cell(0, col).unwrap().0).collect();
            assert_eq!(text, "FINAL");
        } else {
            // Nothing new to show: the last verified frame stays.
            assert_eq!(update.layout, layout.panes);
        }
        let state = shared.lock();
        assert!(state.finished);
        assert!(state.failure.is_none());
    }

    #[test]
    fn attachment_refreshes_membership_after_the_initial_probe() {
        let server = TmuxServer::start().unwrap();
        let initial = layout(&server);
        let signal = server.shell_command(&["wait-for", "-S", "split-ready"]);
        server
            .run(&[
                "split-window",
                "-h",
                "-t",
                TmuxServer::SESSION,
                &format!("printf NEW; {signal}; exec sleep 60"),
            ])
            .unwrap();
        server.run(&["wait-for", "split-ready"]).unwrap();
        let current = layout(&server);
        let added = current
            .panes
            .iter()
            .find(|p| p.id != initial.panes[0].id)
            .unwrap()
            .id;
        let (panes, woken) = start_panes(&server, &initial);
        // No later layout change may be needed to discover the added pane.
        wait_for_row(&panes, &woken, added, "NEW");
        assert_eq!(panes.failure(), None);
    }

    #[test]
    fn programs_asking_for_the_background_get_the_reported_colour() {
        let server = TmuxServer::start().unwrap();
        let reports_colors = server
            .run(&["list-commands"])
            .unwrap()
            .lines()
            .find(|line| line.starts_with("refresh-client "))
            .is_some_and(|line| line.contains("-r "));
        let expected = if reports_colors {
            "f7f7/f4f4/eeee"
        } else {
            // tmux 3.3/3.4 rejects reports and retains its default answer.
            "0000/0000/0000"
        };
        let layout = layout(&server);
        let pane = layout.panes[0].id;
        let (panes, woken) = start_panes(&server, &layout);
        panes.set_colors(gpui::rgb(0x111111), gpui::rgb(0xf7f4ee));
        // Ask until the report has reached tmux, which otherwise answers black.
        // The answer clears the screen first: control mode streams no output
        // for the screen reset of `respawn-pane`, so the old prompt remains.
        server
            .run(&[
                "respawn-pane",
                "-k",
                "-t",
                TmuxServer::SESSION,
                &format!(r"stty -echo -icanon min 0 time 2; i=0; while [ $i -lt 50 ]; do
                    printf '\033]11;?\033\\'; r=$(dd bs=64 count=1 2>/dev/null | tr -d '\033\\')
                    case $r in *{expected}*) printf '\033[H\033[2JBG %s' $r; exec sleep 60;; esac; i=$((i+1)); done
                  printf NONE; exec sleep 60"),
            ])
            .unwrap();
        wait_for_row(&panes, &woken, pane, &format!("BG ]11;rgb:{expected}"));
    }

    #[test]
    fn idle_hidden_resizes_share_one_recovery_on_show() {
        let server = TmuxServer::start().unwrap();
        server
            .run(&[
                "respawn-pane",
                "-k",
                "-t",
                TmuxServer::SESSION,
                "exec sleep 60",
            ])
            .unwrap();
        let layout = layout(&server);
        let pane = layout.panes[0].id;
        let (panes, woken) = start_panes(&server, &layout);
        wait_for_row(&panes, &woken, pane, "");
        panes.set_visible(false);
        let before = panes.recoveries();
        for width in ["93", "107"] {
            server
                .run(&[
                    "resize-window",
                    "-t",
                    TmuxServer::SESSION,
                    "-x",
                    width,
                    "-y",
                    "28",
                ])
                .unwrap();
        }
        panes.wait_for_size(pane, (107, 28));
        // Past the quiet interval, a shown tile would have taken a snapshot.
        assert!(woken.recv_timeout(SETTLE * 3).is_err());
        assert_eq!(panes.recoveries(), before);
        panes.set_visible(true);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            woken
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            if panes.take_update().is_some_and(|update| {
                update
                    .layout
                    .iter()
                    .any(|p| p.id == pane && (p.cols, p.rows) == (107, 28))
            }) {
                break;
            }
        }
        // Both resizes share one snapshot, taken at the final size. tmux can
        // repeat the geometry subscription during it, which costs one more.
        let taken = panes.recoveries() - before;
        assert!((1..=2).contains(&taken), "{taken} snapshots");

        // Output arriving after another hidden resize still reaches the worker.
        panes.set_visible(false);
        server
            .run(&[
                "resize-window",
                "-t",
                TmuxServer::SESSION,
                "-x",
                "94",
                "-y",
                "29",
            ])
            .unwrap();
        panes.send_input(pane, b"streaming").unwrap();
        wait_for_row(&panes, &woken, pane, "streaming");
    }

    /// A hidden pane stale from a resize, on a fresh fixture server.
    fn hidden_after_resize(command: &str) -> (TmuxServer, Panes, mpsc::Receiver<()>, PaneId) {
        hidden_after_resize_on(TmuxServer::start().unwrap(), command)
    }

    fn hidden_after_resize_on(
        server: TmuxServer,
        command: &str,
    ) -> (TmuxServer, Panes, mpsc::Receiver<()>, PaneId) {
        server
            .run(&["respawn-pane", "-k", "-t", TmuxServer::SESSION, command])
            .unwrap();
        let layout = layout(&server);
        let pane = layout.panes[0].id;
        let (panes, woken) = start_panes(&server, &layout);
        wait_for_row(&panes, &woken, pane, "");
        panes.set_visible(false);
        server
            .run(&[
                "resize-window",
                "-t",
                TmuxServer::SESSION,
                "-x",
                "107",
                "-y",
                "28",
            ])
            .unwrap();
        panes.wait_for_size(pane, (107, 28));
        // Past the quiet interval, a shown tile would have taken a snapshot.
        assert!(woken.recv_timeout(SETTLE * 3).is_err());
        (server, panes, woken, pane)
    }

    #[test]
    fn encoded_input_to_a_hidden_stale_pane_waits_for_its_snapshot() {
        let (_server, panes, woken, pane) = hidden_after_resize("exec cat");
        let before = panes.recoveries();
        panes
            .send_reserved_input(pane, Input::Paste("typed".into()), None)
            .unwrap();
        // Encoding waited for the pane's snapshot, then delivered the paste.
        // A repeated geometry subscription can cost one more snapshot.
        assert!((1..=2).contains(&(panes.recoveries() - before)));
        wait_for_row(&panes, &woken, pane, "typed");
    }

    #[test]
    fn a_history_read_of_a_hidden_stale_pane_answers_after_its_snapshot() {
        let (_server, panes, _woken, pane) = hidden_after_resize("exec sleep 60");
        let before = panes.recoveries();
        let screen = panes.read_rows(pane, 0..1).unwrap();
        // The read did not answer from the rows the snapshot replaces.
        assert!((1..=2).contains(&(panes.recoveries() - before)));
        assert_eq!(screen.cols(), 107);
    }

    #[test]
    fn final_output_of_a_hidden_stale_pane_is_drawn_when_its_client_exits() {
        // The pane prints once told to and exits, ending its private session.
        // The short pause lets tmux forward the output before the pane goes,
        // which it need not do under load. Which of the snapshot and the exit
        // comes first depends on timing, and both must show the output.
        let (server, panes, woken, pane) =
            hidden_after_resize("exec sh -c 'stty -echo; read x; printf done; sleep 0.05'");
        server
            .run(&["send-keys", "-t", TmuxServer::SESSION, "Enter"])
            .unwrap();
        wait_for_row(&panes, &woken, pane, "done");
    }

    #[test]
    fn final_output_is_drawn_when_the_server_exits_before_a_capture_is_read() {
        // The pane prints, then ends its session, and with it the server,
        // only once the capture its output asked for is about to be read.
        let server = TmuxServer::start().unwrap();
        let go = server.shell_command(&["wait-for", "go"]);
        let command = format!("exec sh -c 'stty -echo; read x; printf done; {go}'");
        let (server, panes, woken, pane) = hidden_after_resize_on(server, &command);
        let socket = server.socket().unwrap();
        let signal = server.shell_command(&["wait-for", "-S", "go"]);
        let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let gone = socket.clone();
        let hook_ran = ran.clone();
        crate::seed::BEFORE_READ.lock().unwrap().push((
            socket.clone(),
            Box::new(move |_: &[String]| {
                hook_ran.store(true, std::sync::atomic::Ordering::SeqCst);
                let _ = std::process::Command::new("/bin/sh")
                    .args(["-c", &signal])
                    .status();
                let deadline = Instant::now() + Duration::from_secs(5);
                while gone.exists() && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(10));
                }
            }),
        ));
        server
            .run(&["send-keys", "-t", TmuxServer::SESSION, "Enter"])
            .unwrap();
        wait_for_row(&panes, &woken, pane, "done");
        assert!(
            ran.load(std::sync::atomic::Ordering::SeqCst),
            "no capture was read"
        );
        crate::seed::BEFORE_READ
            .lock()
            .unwrap()
            .retain(|(ours, _)| *ours != socket);
    }

    #[test]
    fn a_recovered_pane_is_shown_when_its_neighbors_capture_cannot_be_read() {
        let server = TmuxServer::start().unwrap();
        server
            .run(&["split-window", "-h", "-t", TmuxServer::SESSION])
            .unwrap();
        // The right pane fills its line, so its cursor waits in the margin and
        // its engine copy is only a capture: only a snapshot redraws it.
        let cols = layout(&server).panes[1].cols;
        let ready = server.shell_command(&["wait-for", "-S", "filled"]);
        let command = format!(
            "exec sh -c 'head -c {cols} /dev/zero | tr \"\\\\0\" x; {ready}; exec sleep 60'"
        );
        let right = format!("{}:0.1", TmuxServer::SESSION);
        server
            .run(&["respawn-pane", "-k", "-t", &right, &command])
            .unwrap();
        server.run(&["wait-for", "filled"]).unwrap();
        let layout = layout(&server);
        let (panes, woken) = start_panes(&server, &layout);
        // The left pane's snapshot is read; the server stops just before the
        // right pane's is. Its buffers are named after it.
        fn stop_before(
            socket: std::path::PathBuf,
            pane: PaneId,
            stop: String,
            stopped: std::sync::Arc<std::sync::atomic::AtomicBool>,
        ) -> crate::seed::Hook {
            Box::new(move |names: &[String]| {
                let suffix = format!("-{}-0", pane.0);
                if !names.iter().any(|name| name.ends_with(&suffix)) {
                    let again = stop_before(socket.clone(), pane, stop, stopped);
                    crate::seed::BEFORE_READ
                        .lock()
                        .unwrap()
                        .push((socket, again));
                    return;
                }
                stopped.store(true, std::sync::atomic::Ordering::SeqCst);
                let _ = std::process::Command::new("/bin/sh")
                    .args(["-c", &stop])
                    .status();
                let deadline = Instant::now() + Duration::from_secs(5);
                while socket.exists() && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(10));
                }
            })
        }
        let socket = server.socket().unwrap();
        let stop = server.shell_command(&["kill-server"]);
        let stopped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let hook = stop_before(socket.clone(), layout.panes[1].id, stop, stopped.clone());
        crate::seed::BEFORE_READ
            .lock()
            .unwrap()
            .push((socket.clone(), hook));
        server
            .run(&[
                "resize-window",
                "-t",
                TmuxServer::SESSION,
                "-x",
                "107",
                "-y",
                "28",
            ])
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut resized = false;
        while !resized && !panes.is_finished() {
            let _ = woken.recv_timeout(deadline.saturating_duration_since(Instant::now()));
            assert!(Instant::now() < deadline, "no frame at the new size");
            resized = panes
                .take_update()
                .is_some_and(|update| update.layout.iter().all(|pane| pane.rows == 28));
        }
        resized |= panes
            .take_update()
            .is_some_and(|update| update.layout.iter().all(|pane| pane.rows == 28));
        assert!(stopped.load(std::sync::atomic::Ordering::SeqCst));
        assert!(resized, "the recovered pane's frame was not shown");
        crate::seed::BEFORE_READ
            .lock()
            .unwrap()
            .retain(|(ours, _)| *ours != socket);
    }

    #[test]
    fn a_repeated_geometry_report_keeps_a_pane_drawn_at_the_new_layout() {
        let rect = |id, left| layout::Pane {
            id: PaneId(id),
            left,
            top: 0,
            cols: 10,
            rows: 3,
        };
        let pane = |size, needs_capture| LivePane {
            terminal: Terminal::new(10, 2, 0).unwrap(),
            size,
            offset: (0, 0),
            captured: false,
            needs_capture,
            recovery_deadline: None,
            expects_character_start: false,
            held: None,
        };
        // Resized from two rows to three: the first pane's snapshot is drawn
        // at the new size, the second still waits for its own.
        let first = pane((10, 3), false);
        let mut second = pane((10, 2), true);
        second.offset = (11, 0);
        let mut window = WindowState {
            layout: layout::Change {
                window: 0,
                panes: vec![rect(1, 0), rect(2, 11)],
            },
            terminals: vec![(PaneId(1), first), (PaneId(2), second)],
            geometry_changed: true,
            settle_at: None,
            idle_resize: false,
            drawn_since_layout: true,
            hidden: false,
            generation: 0,
            inputs: vec![],
            reads: vec![],
            reported: None,
        };
        let (commands, _) = mpsc::channel();
        let control = Control {
            commands,
            pending: Mutex::new(VecDeque::new()),
        };
        let apply_event = |window: &mut WindowState, event| {
            apply(event, window, &mut None, &control, 0, &mut vec![]).unwrap();
        };
        // tmux repeats the layout's report, which the second pane does not
        // hold yet: same rectangles.
        apply_event(
            &mut window,
            Event::Geometry(b"%1/0/0/10/3;%2/11/0/10/3;/".to_vec()),
        );
        assert!(window.terminals[0].1.needs_capture);
        assert!(window.drawn_since_layout);
        let mut resized = window.layout.clone();
        resized.panes[0].rows = 4;
        apply_event(&mut window, Event::Layout(resized));
        assert!(!window.drawn_since_layout);
    }

    #[test]
    fn a_capture_only_pane_holds_no_output_through_a_resize() {
        let pane = LivePane {
            terminal: Terminal::new(10, 2, 0).unwrap(),
            size: (10, 2),
            offset: (0, 0),
            captured: true,
            needs_capture: false,
            recovery_deadline: None,
            expects_character_start: false,
            held: None,
        };
        let mut window = WindowState {
            layout: layout::Change {
                window: 0,
                panes: vec![],
            },
            terminals: vec![(PaneId(1), pane)],
            geometry_changed: false,
            settle_at: None,
            idle_resize: false,
            drawn_since_layout: false,
            hidden: false,
            generation: 0,
            inputs: vec![],
            reads: vec![],
            reported: None,
        };
        let resized = layout::Change {
            window: 0,
            panes: vec![layout::Pane {
                id: PaneId(1),
                left: 0,
                top: 0,
                cols: 20,
                rows: 3,
            }],
        };
        window.change_layout(resized, 0).unwrap();
        assert!(window.terminals[0].1.held.is_none());
    }

    #[test]
    fn live_geometry_recovers_resize_split_zoom_and_removed_panes() {
        let server = TmuxServer::start().unwrap();
        let signal = server.shell_command(&["wait-for", "-S", "first-ready"]);
        server
            .run(&[
                "respawn-pane",
                "-k",
                "-t",
                TmuxServer::SESSION,
                &format!("printf FIRST; {signal}; exec sleep 60"),
            ])
            .unwrap();
        server.run(&["wait-for", "first-ready"]).unwrap();
        server
            .run(&["set-option", "-w", "pane-border-status", "top"])
            .unwrap();
        let initial = layout(&server);
        let first = initial.panes[0].id;
        let (panes, woken) = start_panes(&server, &initial);
        wait_for_row(&panes, &woken, first, "FIRST");
        let content_layout = || {
            let mut visible = layout(&server);
            for pane in &mut visible.panes {
                let values = server
                    .run(&[
                        "display-message",
                        "-p",
                        "-t",
                        &format!("%{}", pane.id.0),
                        "#{pane_left} #{pane_top} #{pane_width} #{pane_height}",
                    ])
                    .unwrap();
                let values: Vec<u16> = values
                    .split_whitespace()
                    .map(|v| v.parse().unwrap())
                    .collect();
                (pane.left, pane.top, pane.cols, pane.rows) =
                    (values[0], values[1], values[2], values[3]);
            }
            visible
        };
        let wait = |expected: &layout::Change| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                assert_eq!(panes.failure(), None);
                assert!(
                    Instant::now() < deadline,
                    "layout did not settle: {expected:?}"
                );
                if let Some(update) = panes.take_update() {
                    // No update may pair a rebuilt screen with stale geometry.
                    for (id, screen) in &update.screens {
                        let rect = update.layout.iter().find(|p| p.id == *id).unwrap();
                        assert_eq!((screen.cols(), screen.rows()), (rect.cols, rect.rows));
                    }
                    if update.layout == expected.panes
                        && update.screens.len() == expected.panes.len()
                    {
                        let (_, screen) =
                            update.screens.iter().find(|(id, _)| *id == first).unwrap();
                        let text: String =
                            (0..5).map(|col| screen.cell(0, col).unwrap().0).collect();
                        assert_eq!(text, "FIRST");
                        break;
                    }
                }
                let _ = woken.recv_timeout(Duration::from_millis(20));
            }
        };
        server
            .run(&["set-option", "-w", "pane-border-status", "bottom"])
            .unwrap();
        wait(&content_layout());
        server
            .run(&[
                "resize-window",
                "-t",
                TmuxServer::SESSION,
                "-x",
                "120",
                "-y",
                "30",
            ])
            .unwrap();
        wait(&content_layout());
        server
            .run(&[
                "split-window",
                "-h",
                "-t",
                TmuxServer::SESSION,
                "exec sleep 60",
            ])
            .unwrap();
        let split = layout(&server);
        wait(&content_layout());
        let second = split.panes.iter().find(|pane| pane.id != first).unwrap().id;
        server
            .run(&["resize-pane", "-Z", "-t", &format!("%{}", first.0)])
            .unwrap();
        wait(&content_layout());
        server
            .run(&["resize-pane", "-Z", "-t", &format!("%{}", first.0)])
            .unwrap();
        wait(&content_layout());
        server
            .run(&["kill-pane", "-t", &format!("%{}", second.0)])
            .unwrap();
        wait(&content_layout());
    }

    #[test]
    fn attachment_publishes_existing_styles_before_applying_new_output() {
        let server = TmuxServer::start().unwrap();
        // This server-side event hook prints outside any command reply guards.
        server
            .run(&[
                "set-hook",
                "-g",
                "client-attached",
                "display-message -p hook-printed",
            ])
            .unwrap();
        let session = TmuxServer::SESSION;
        let signal = server.shell_command(&["wait-for", "-S", "seed-ready"]);
        let script =
            format!("printf '\\033[2J\\033[H\\033[45mSEEDED\\033[0m'; {signal}; exec sleep 60");
        server
            .run(&["respawn-pane", "-k", "-t", session, &script])
            .unwrap();
        server.run(&["wait-for", "seed-ready"]).unwrap();
        let layout = layout(&server);
        let pane = layout.panes[0].id;
        let (panes, woken) = start_panes(&server, &layout);
        woken.recv_timeout(Duration::from_secs(10)).unwrap();
        let update = panes.take_update().unwrap();
        let (_, screen) = update.screens.iter().find(|(id, _)| *id == pane).unwrap();
        let text: String = (0..6).map(|col| screen.cell(0, col).unwrap().0).collect();
        assert_eq!(text, "SEEDED");
        assert_eq!(
            screen.cell(0, 0).unwrap().1.style.background,
            agent_interface_term::Color::Palette(5)
        );
        panes.send_input(pane, b"more").unwrap();
        wait_for_row(&panes, &woken, pane, "SEEDEDmore");
    }

    #[test]
    fn an_unsafe_capture_hook_fails_attachment_without_stopping_the_server() {
        let server = TmuxServer::start().unwrap();
        server
            .run(&[
                "set-hook",
                "-g",
                "after-capture-pane",
                "display-message -p hooked",
            ])
            .unwrap();
        let client = server
            .control(&[
                "attach-session",
                "-f",
                "no-output,ignore-size,new-layouts",
                "-t",
                TmuxServer::SESSION,
            ])
            .unwrap();
        let result = Panes::start(
            client,
            &server.socket().unwrap(),
            &layout(&server),
            100,
            || {},
        );
        assert!(result.err().unwrap().to_string().contains("recovery hooks"));
        assert!(
            server
                .run(&["has-session", "-t", TmuxServer::SESSION])
                .is_ok()
        );
    }

    #[test]
    fn an_initial_margin_cursor_recovers_before_applying_a_cursor_left_edit() {
        margin_cursor_edit(true, false);
    }

    #[test]
    fn a_streamed_margin_cursor_recovers_while_input_replies_arrive() {
        margin_cursor_edit(false, false);
    }

    #[test]
    fn a_margin_transition_inside_one_write_recovers_before_publishing() {
        margin_cursor_edit(false, true);
    }

    fn margin_cursor_edit(initial: bool, combined: bool) {
        let server = TmuxServer::start().unwrap();
        let session = TmuxServer::SESSION;
        let signal = server.shell_command(&["wait-for", "-S", "seed-ready"]);
        let read = "dd bs=1 count=1 of=/dev/null 2>/dev/null";
        let fill = if combined {
            "printf '%0200d\\033[5DX' 0"
        } else {
            "printf '%0200d' 0"
        };
        let start = if initial {
            format!("{fill};")
        } else {
            String::new()
        };
        let after = if initial {
            String::new()
        } else {
            format!("{read}; {fill};")
        };
        let edit = if combined {
            String::new()
        } else {
            format!("{read}; printf '\\033[5DX';")
        };
        let script = format!(
            "stty -echo -icanon; printf '\\033[2J\\033[H'; {start} {signal}; {after} {edit} exec sleep 60"
        );
        server
            .run(&["respawn-pane", "-k", "-t", session, &script])
            .unwrap();
        server.run(&["wait-for", "seed-ready"]).unwrap();
        let layout = layout(&server);
        let pane = layout.panes[0].id;
        let (panes, woken) = start_panes(&server, &layout);
        if !initial {
            wait_for_row(&panes, &woken, pane, "");
            panes.send_input(pane, b"g").unwrap();
        }
        if !combined {
            wait_for_row(&panes, &woken, pane, &"0".repeat(200));
            for _ in 0..8 {
                panes.send_input(pane, b"g").unwrap();
            }
        }
        let expected = format!("{}X{}", "0".repeat(195), "0".repeat(4));
        wait_for_row(&panes, &woken, pane, &expected);
        assert_eq!(panes.failure(), None);
        assert!(server.run(&["has-session", "-t", session]).is_ok());
    }

    #[test]
    fn input_does_not_block_output_draining_during_recovery() {
        let server = TmuxServer::start().unwrap();
        let session = TmuxServer::SESSION;
        let signal = server.shell_command(&["wait-for", "-S", "seed-ready"]);
        let received_input = server.address().0.join("received-input");
        let producer_done = received_input.with_file_name("producer-done");
        // Every thousandth full-width line backs up from the margin, so
        // recoveries run while the input is in flight. The start byte is read
        // on its own: `head -c 1` reads a whole block, and on a busy machine
        // the input that follows it arrives in that block and is lost.
        let script = format!(
            "stty -echo -icanon; {signal}; dd bs=1 count=1 >/dev/null 2>&1; \
             c=$(stty size | cut -d' ' -f2); \
             (awk -v c=\"$c\" 'BEGIN {{ l = sprintf(\"%\" c \"s\", \"\"); gsub(/ /, \"x\", l); for (i = 0; i < 6291456 / c; i++) {{ printf \"%s\", l; if (i % 1000 == 0) printf \"\\b\\r\\n\" }} }}'; echo $? > '{}') & producer=$!; \
             head -c 524288 > '{}'; wait $producer; \
             printf '\\r\\033[2J\\033[HDONE'; exec sleep 60",
            producer_done.display(),
            received_input.display()
        );
        server
            .run(&["respawn-pane", "-k", "-t", session, &script])
            .unwrap();
        server.run(&["wait-for", "seed-ready"]).unwrap();
        let layout = layout(&server);
        let pane = layout.panes[0].id;
        let (panes, woken) = start_panes(&server, &layout);
        let panes = Arc::new(panes);
        wait_for_row(&panes, &woken, pane, "");
        note_captures(&server);
        panes.send_input(pane, b"g").unwrap();
        let (sent, received) = mpsc::channel();
        let writing = Arc::clone(&panes);
        let input: Vec<u8> = (0..524288).map(|i| b'a' + (i % 26) as u8).collect();
        let expected = input.clone();
        // Moving 6 MiB out and 512 KiB in takes about 3 s, but over a minute
        // on a starved machine. A regression deadlocks instead, which a long
        // wait still catches.
        let patience = Duration::from_secs(120);
        let writer = thread::spawn(move || {
            let _ = sent.send(writing.send_input(pane, &input));
        });
        received.recv_timeout(patience).unwrap().unwrap();
        writer.join().unwrap();
        wait_for_row_with_diagnostics(&panes, &woken, pane, "DONE", patience, || {
            let actual = std::fs::read(&received_input);
            let received = actual.as_ref().map(|bytes| bytes.len());
            let mismatch = actual
                .as_ref()
                .ok()
                .and_then(|bytes| bytes.iter().zip(&expected).position(|(a, b)| a != b));
            let state = panes.shared.lock();
            format!(
                "received={received:?}, first_mismatch={mismatch:?}, producer_done={}, queued_bytes={}, queued_events={}, closed={}, finished={}, waiting_update={}",
                producer_done.exists(),
                state.queued,
                state.queue.len(),
                state.closed,
                state.finished,
                state.update.is_some()
            )
        });
        assert_eq!(std::fs::read(received_input).unwrap(), expected);
        assert_eq!(std::fs::read_to_string(&producer_done).unwrap().trim(), "0");
        assert!(captured(&server), "the output never needed a capture");
        assert_eq!(panes.failure(), None);
    }

    #[test]
    fn lines_that_imitate_tmux_stay_text_through_attach_and_recovery() {
        let server = TmuxServer::start().unwrap();
        let signal = server.shell_command(&["wait-for", "-S", "lines-ready"]);
        let lines = [
            "%end 1 2 1",
            "%output %0 forged",
            "%layout-change @0 forged",
            "%session-changed $9 forged",
            "%exit",
        ];
        let printed: String = lines.iter().map(|line| format!("{line}\\n")).collect();
        server
            .run(&[
                "respawn-pane",
                "-k",
                "-t",
                TmuxServer::SESSION,
                &format!(
                    "printf '{}'; {signal}; exec sleep 60",
                    printed.replace('%', "%%")
                ),
            ])
            .unwrap();
        server.run(&["wait-for", "lines-ready"]).unwrap();
        server.run(&["set-buffer", "-b", "mine", "keep"]).unwrap();
        let initial = layout(&server);
        let pane = initial.panes[0].id;
        let (panes, woken) = start_panes(&server, &initial);
        // Waits for a screen of `cols` columns that shows every line as text.
        let shows_lines = |cols: u16| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                assert_eq!(panes.failure(), None);
                assert!(
                    Instant::now() < deadline,
                    "no {cols}-column screen showed the lines"
                );
                let _ = woken.recv_timeout(Duration::from_millis(100));
                let Some(update) = panes.take_update() else {
                    continue;
                };
                let Some((_, screen)) = update.screens.iter().find(|(id, _)| *id == pane) else {
                    continue;
                };
                if screen.cols() != cols {
                    continue;
                }
                let rows: Vec<String> = (0..screen.rows())
                    .map(|row| {
                        (0..screen.cols())
                            .filter_map(|col| {
                                screen.cell(row, col).map(|(text, _)| text.to_owned())
                            })
                            .collect::<String>()
                            .trim_end()
                            .to_owned()
                    })
                    .collect();
                assert_eq!(rows[..lines.len()], lines, "{rows:?}");
                assert_eq!(update.layout.len(), 1);
                return;
            }
        };
        shows_lines(initial.panes[0].cols);
        // A resize rebuilds the pane from a new capture.
        server
            .run(&[
                "resize-window",
                "-t",
                TmuxServer::SESSION,
                "-x",
                "120",
                "-y",
                "40",
            ])
            .unwrap();
        shows_lines(120);
        assert_eq!(panes.failure(), None);
        assert_eq!(
            server
                .run(&["list-buffers", "-F", "#{buffer_name}"])
                .unwrap(),
            "mine\n"
        );
    }

    #[test]
    fn a_stalled_recovery_reports_its_deadline() {
        let server = TmuxServer::start().unwrap();
        let session = TmuxServer::SESSION;
        server
            .run(&["respawn-pane", "-k", "-t", session, "exec cat"])
            .unwrap();
        let layout = layout(&server);
        let pane = layout.panes[0].id;
        let (panes, woken) = start_panes(&server, &layout);
        wait_for_row(&panes, &woken, pane, "");
        // Change only this private fixture after the startup hook check.
        // The hook's guard is ignored, but its wait stalls the capture line;
        // the recovery must report its deadline instead of waiting forever.
        server
            .run(&[
                "set-hook",
                "-g",
                "after-refresh-client",
                "wait-for recovery-release",
            ])
            .unwrap();
        // The erase echoed after a full-width line needs a capture.
        panes
            .send_input(
                pane,
                &[vec![b'x'; usize::from(layout.panes[0].cols)], vec![0x7f]].concat(),
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while panes.failure().is_none() && Instant::now() < deadline {
            let _ = woken.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        }
        let failure = panes.failure();
        server.run(&["wait-for", "-S", "recovery-release"]).unwrap();
        assert!(
            failure
                .as_ref()
                .is_some_and(|failure| failure.contains("timed out recovering")),
            "{failure:?}"
        );
    }

    #[test]
    fn local_history_scroll_survives_capture_and_typing_returns_to_live_output() {
        use agent_interface_term::input::Scroll;
        let server = TmuxServer::start().unwrap();
        let script = "stty raw -echo; printf 'history-first\\r\\n'; i=0; while [ \"$i\" -lt 60 ]; do printf 'history-%02d\\r\\n' \"$i\"; i=$((i+1)); done; printf '\\033[2J\\033[Hlive-ready'; exec cat";
        server
            .run(&[
                "respawn-pane",
                "-k",
                "-t",
                TmuxServer::SESSION,
                "sh",
                "-c",
                script,
            ])
            .unwrap();
        let layout = layout(&server);
        let pane = layout.panes[0].id;
        let (panes, woken) = start_panes(&server, &layout);
        wait_for_row(&panes, &woken, pane, "live-ready");
        panes
            .send_reserved_input(pane, Input::Scroll(Scroll::Top), None)
            .unwrap();
        wait_for_row(&panes, &woken, pane, "history-first");
        // Another private-fixture client fills the line and backs up from the
        // margin while this viewer reads history. Its capture recovery must
        // keep the local view.
        note_captures(&server);
        server
            .run(&[
                "send-keys",
                "-l",
                "-t",
                &format!("%{}", pane.0),
                &format!(
                    "{}\x08",
                    "x".repeat(usize::from(layout.panes[0].cols) - "live-ready".len())
                ),
            ])
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !captured(&server) {
            assert!(
                Instant::now() < deadline,
                "the output never needed a capture"
            );
            thread::sleep(Duration::from_millis(5));
        }
        wait_for_row(&panes, &woken, pane, "history-first");
        panes
            .send_reserved_input(pane, Input::Paste("typed".into()), None)
            .unwrap();
        wait_for_row(&panes, &woken, pane, "live-readyxxx");
        assert_eq!(panes.failure(), None);
    }

    #[test]
    fn worker_encodes_application_keys_paste_and_mouse_in_stream_order() {
        use agent_interface_term::input::{Button, KeyPress, MouseAction, Pointer};
        let server = TmuxServer::start().unwrap();
        server
            .run(&["set-option", "-s", "extended-keys", "on"])
            .unwrap();
        // tmux 3.3 and 3.4 already emit CSI-u. Newer versions expose a
        // format option; select CSI-u there without skipping any input checks.
        let configurable_extended_keys = server
            .run(&["show-options", "-s"])
            .unwrap()
            .lines()
            .any(|line| line.starts_with("extended-keys-format "));
        if configurable_extended_keys {
            server
                .run(&["set-option", "-s", "extended-keys-format", "csi-u"])
                .unwrap();
        }
        // Before tmux 3.5, shifted letters keep the lowercase codepoint.
        // Read the whole server-encoded key so no byte spills into the paste.
        let extended = if configurable_extended_keys {
            "1b5b37323b3675" // CSI 72;6u
        } else {
            "1b5b3130343b3675" // CSI 104;6u
        };
        let script = "stty raw -echo; printf '\\033[>4;2m\\033[?1h\\033[2J\\033[Harrow-ready'; arrow=$(dd bs=1 count=3 2>/dev/null | od -An -tx1 | tr -d '[:space:]'); printf '\\033[2J\\033[Hextended-ready%s' \"$arrow\"; extended=$(dd bs=1 count=$1 2>/dev/null | od -An -tx1 | tr -d '[:space:]'); printf '\\033[?2004h\\033[2J\\033[Hpaste-ready%s' \"$extended\"; pasted=$(dd bs=1 count=15 2>/dev/null | od -An -tx1 | tr -d '[:space:]'); printf '\\033[?1000h\\033[?1006h\\033[2J\\033[Hpaste:%s' \"$pasted\"; mouse=$(dd bs=1 count=28 2>/dev/null | od -An -tx1 | tr -d '[:space:]'); printf '\\033[?1002h\\033[2J\\033[Hmouse:%s' \"$mouse\"; drag=$(dd bs=1 count=28 2>/dev/null | od -An -tx1 | tr -d '[:space:]'); printf '\\033[2J\\033[Hdrag:%s' \"$drag\"; exec cat";
        server
            .run(&[
                "respawn-pane",
                "-k",
                "-t",
                TmuxServer::SESSION,
                "sh",
                "-c",
                script,
                "input-fixture",
                &(extended.len() / 2).to_string(),
            ])
            .unwrap();
        let layout = layout(&server);
        let pane = layout.panes[0].id;
        let (panes, woken) = start_panes(&server, &layout);
        wait_for_row(&panes, &woken, pane, "arrow-ready");
        panes
            .send_reserved_input(
                pane,
                Input::Key(KeyPress {
                    key: "up".into(),
                    ..Default::default()
                }),
                None,
            )
            .unwrap();
        wait_for_row(&panes, &woken, pane, "extended-ready1b4f41");
        panes
            .send_reserved_input(
                pane,
                Input::Key(KeyPress {
                    key: "h".into(),
                    control: true,
                    shift: true,
                    ..Default::default()
                }),
                None,
            )
            .unwrap();
        wait_for_row(&panes, &woken, pane, &format!("paste-ready{extended}"));
        panes
            .send_reserved_input(pane, Input::Paste("ok\n".into()), None)
            .unwrap();
        wait_for_row(&panes, &woken, pane, "paste:1b5b3230307e6f6b0a1b5b3230317e");
        let pointer = Pointer {
            x: 2.5,
            y: 3.5,
            cols: layout.panes[0].cols,
            rows: layout.panes[0].rows,
            cell_width: 8,
            cell_height: 16,
            ..Default::default()
        };
        panes
            .send_reserved_input(pane, Input::Click(pointer, Button::Left), None)
            .unwrap();
        panes
            .send_reserved_input(pane, Input::Wheel(pointer, -1), None)
            .unwrap();
        wait_for_row(
            &panes,
            &woken,
            pane,
            "mouse:1b5b3c303b333b344d1b5b3c303b333b346d1b5b3c36343b333b344d",
        );
        panes
            .send_reserved_input(
                pane,
                Input::Mouse(pointer, MouseAction::Press(Button::Left)),
                None,
            )
            .unwrap();
        let moved = Pointer { x: 4.5, ..pointer };
        panes
            .send_reserved_input(
                pane,
                Input::Mouse(moved, MouseAction::Move(Some(Button::Left))),
                None,
            )
            .unwrap();
        panes
            .send_reserved_input(
                pane,
                Input::Mouse(moved, MouseAction::Release(Button::Left)),
                None,
            )
            .unwrap();
        wait_for_row(
            &panes,
            &woken,
            pane,
            "drag:1b5b3c303b333b344d1b5b3c33323b353b344d1b5b3c303b353b346d",
        );
        assert!(
            panes
                .send_reserved_input(
                    PaneId(u32::MAX),
                    Input::Paste("wrong destination".into()),
                    None
                )
                .is_err()
        );
        assert_eq!(panes.failure(), None);
    }

    #[test]
    fn a_pane_removed_during_recovery_does_not_stop_its_neighbor() {
        let server = TmuxServer::start().unwrap();
        let session = TmuxServer::SESSION;
        server
            .run(&["respawn-pane", "-k", "-t", session, "exec cat"])
            .unwrap();
        server
            .run(&["split-window", "-h", "-t", session, "exec cat"])
            .unwrap();
        let layout = layout(&server);
        let gone = layout.panes[0].id;
        let alive = layout.panes[1].id;
        let (panes, woken) = start_panes(&server, &layout);
        wait_for_row(&panes, &woken, gone, "");
        // Remove the private fixture pane precisely between pause and capture.
        server
            .run(&[
                "set-hook",
                "-g",
                "after-refresh-client",
                &format!("kill-pane -t '%{}'", gone.0),
            ])
            .unwrap();
        // The erase echoed after a full-width line needs a capture.
        let mut line = vec![b'x'; usize::from(layout.panes[0].cols)];
        line.push(0x7f);
        panes.send_input(gone, &line).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !panes.shared.lock().gone.contains(&gone) {
            assert!(
                Instant::now() < deadline,
                "pane was not retired: {:?}",
                panes.failure()
            );
            thread::sleep(Duration::from_millis(10));
        }
        assert!(panes.send_input(gone, b"lost").is_err());
        panes.send_input(alive, b"alive").unwrap();
        wait_for_row(&panes, &woken, alive, "alive");
        assert_eq!(panes.failure(), None);
    }

    /// Notes each capture on this private fixture server from now on.
    fn note_captures(server: &TmuxServer) {
        server
            .run(&[
                "set-hook",
                "-g",
                "after-capture-pane",
                "set-option -g @captured 1",
            ])
            .unwrap();
    }

    /// Whether the fixture server has captured a pane since
    /// [`note_captures`].
    fn captured(server: &TmuxServer) -> bool {
        !server
            .run(&["show-option", "-gqv", "@captured"])
            .unwrap()
            .trim()
            .is_empty()
    }

    /// Waits until the pane's screen shows `text` on its first row.
    fn wait_for_row(panes: &Panes, woken: &mpsc::Receiver<()>, pane: PaneId, text: &str) {
        wait_for_row_with_diagnostics(
            panes,
            woken,
            pane,
            text,
            Duration::from_secs(10),
            String::new,
        );
    }

    fn wait_for_row_with_diagnostics(
        panes: &Panes,
        woken: &mpsc::Receiver<()>,
        pane: PaneId,
        text: &str,
        wait: Duration,
        diagnostics: impl Fn() -> String,
    ) {
        let deadline = Instant::now() + wait;
        let mut last_row = None;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(
                woken.recv_timeout(left).is_ok(),
                "no update showed {text:?}; last_row={last_row:?}; failure: {:?}; {}",
                panes.failure(),
                diagnostics()
            );
            let Some(update) = panes.take_update() else {
                continue;
            };
            for (id, screen) in update.screens {
                let row: String = (0..screen.cols())
                    .filter_map(|col| screen.cell(0, col).map(|(text, _)| text.to_owned()))
                    .collect();
                if id == pane {
                    if row.starts_with(text) {
                        return;
                    }
                    last_row = Some(row.chars().take(80).collect::<String>());
                }
            }
        }
    }

    #[test]
    fn changes_made_while_an_update_waits_arrive_after_the_client_exits() {
        let server = TmuxServer::start().unwrap();
        let session = TmuxServer::SESSION;
        server
            .run(&["respawn-pane", "-k", "-t", session, "exec cat"])
            .unwrap();
        let id = server
            .run(&["display-message", "-p", "-t", session, "#{pane_id}"])
            .unwrap();
        let pane = PaneId(id.trim().trim_start_matches('%').parse().unwrap());
        let layout = layout(&server);
        let (panes, woken) = start_panes(&server, &layout);

        wait_for_row(&panes, &woken, pane, "");
        // The first update waits, untaken, while more output arrives and the
        // client exits.
        panes.send_input(pane, b"first").unwrap();
        woken.recv_timeout(Duration::from_secs(10)).unwrap();
        panes.send_input(pane, b" second").unwrap();
        std::thread::sleep(Duration::from_millis(300));
        server.run(&["kill-server"]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !panes.shared.lock().closed {
            assert!(Instant::now() < deadline, "the reader did not close");
            thread::sleep(Duration::from_millis(10));
        }
        // Closed already, though its last update is still to be taken.
        assert!(panes.closed() && !panes.is_finished());
        assert!(panes.send_input(pane, b"too late").is_err());
        assert!(panes.take_update().is_some());
        wait_for_row(&panes, &woken, pane, "first second");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !panes.is_finished() {
            assert!(Instant::now() < deadline, "the worker did not finish");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(panes.failure(), None);
    }

    /// Attaches a control-mode client to [`TmuxServer::SESSION`] and starts
    /// [`Panes`] with a wake channel.
    fn start_panes(server: &TmuxServer, initial: &layout::Change) -> (Panes, mpsc::Receiver<()>) {
        let client = server
            .control(&[
                "attach-session",
                "-f",
                "no-output,ignore-size,new-layouts",
                "-t",
                TmuxServer::SESSION,
            ])
            .unwrap();
        let (wake, woken) = mpsc::channel();
        let panes = Panes::start(client, &server.socket().unwrap(), initial, 100, move || {
            let _ = wake.send(());
        })
        .unwrap();
        (panes, woken)
    }

    /// Returns the visible panes of the server's session.
    fn layout(server: &TmuxServer) -> layout::Change {
        let fields = server
            .run(&[
                "display-message",
                "-p",
                "-t",
                TmuxServer::SESSION,
                "#{window_id} #{window_layout} #{window_visible_layout} #{window_raw_flags}",
            ])
            .unwrap();
        layout::parse(format!("%layout-change {fields}").as_bytes()).unwrap()
    }

    #[test]
    fn a_cancelled_reader_reads_the_clients_output_to_its_end() {
        let server = TmuxServer::start().unwrap();
        let session = TmuxServer::SESSION;
        server
            .run(&["respawn-pane", "-k", "-t", session, "exec yes streaming"])
            .unwrap();
        let mut client = server.control(&["attach-session", "-t", session]).unwrap();
        // The client's output fills its pipe while nothing reads it.
        std::thread::sleep(Duration::from_millis(500));
        let shared = Shared {
            state: Mutex::new(State {
                cancelled: true,
                ..State::default()
            }),
            changed: Condvar::new(),
            wake: Mutex::new(None),
        };
        let stdout = client.stdout.take().unwrap();
        drop(client.stdin.take());
        // Read on another thread, so that a client that never exits fails
        // the test instead of hanging it: killing the client ends the read.
        let reader =
            std::thread::spawn(move || read(&shared, stdout, Decoder::new(), 0, None, vec![]));

        let deadline = Instant::now() + Duration::from_secs(10);
        while client.try_wait().unwrap().is_none() {
            if Instant::now() > deadline {
                let _ = client.kill();
                let _ = client.wait();
                panic!("the client did not exit");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        reader.join().unwrap();
    }

    #[test]
    fn a_quiet_panes_change_joins_the_waiting_update() {
        let server = TmuxServer::start().unwrap();
        let session = TmuxServer::SESSION;
        server
            .run(&["respawn-pane", "-k", "-t", session, "exec cat"])
            .unwrap();
        // Paced, so the echo does not queue behind a flood in a slow build.
        let stream = "while :; do echo streaming; sleep 0.02; done";
        server
            .run(&["split-window", "-v", "-t", session, "sh", "-c", stream])
            .unwrap();
        let layout = layout(&server);
        let quiet = layout.panes[0].id;
        let (panes, woken) = start_panes(&server, &layout);

        wait_for_row(&panes, &woken, quiet, "");
        // An update holding the streaming pane waits, untaken, when the quiet
        // pane echoes a key. Only joining changes a waiting update, so without
        // it the echo never shows in this one.
        woken.recv_timeout(Duration::from_secs(10)).unwrap();
        panes.send_input(quiet, b"x").unwrap();
        let echoed = |update: &Update| {
            update.screens.iter().any(|(id, screen)| {
                *id == quiet && screen.cell(0, 0).is_some_and(|(t, _)| t == "x")
            })
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !panes.shared.lock().update.as_ref().is_some_and(echoed) {
            assert!(
                Instant::now() < deadline,
                "the echo waited for the next update"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn recovered_content_geometry_never_joins_an_old_waiting_rectangle() {
        let server = TmuxServer::start().unwrap();
        let session = TmuxServer::SESSION;
        server
            .run(&["respawn-pane", "-k", "-t", session, "exec cat"])
            .unwrap();
        server
            .run(&[
                "split-window",
                "-v",
                "-t",
                session,
                "sh",
                "-c",
                "while :; do echo streaming; sleep 0.02; done",
            ])
            .unwrap();
        server
            .run(&["set-option", "-w", "pane-border-status", "top"])
            .unwrap();
        let layout = layout(&server);
        let quiet = layout.panes[0].id;
        let (panes, woken) = start_panes(&server, &layout);
        wait_for_row(&panes, &woken, quiet, "");
        // Consume the full line's echo before holding the old rectangle. The
        // erase echoed at the margin must trigger recovery, without an
        // earlier partial screen joining the waiting update.
        let prefix = "x".repeat(usize::from(layout.panes[0].cols));
        panes.send_input(quiet, prefix.as_bytes()).unwrap();
        wait_for_row(&panes, &woken, quiet, &prefix);
        // Remove the fixture's subscription to reproduce the interval before its
        // next notification deterministically. This changes only this client.
        panes
            .control
            .send(
                "refresh-client -B content-geometry\n",
                ReplyOwner::Input(quiet),
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !panes.control.pending.lock().unwrap().is_empty() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
        // Drain any subscription-seeded frame, then hold a neighbor-only update.
        loop {
            if let Some(update) = panes.shared.lock().update.as_ref()
                && !update.screens.iter().any(|(id, _)| *id == quiet)
            {
                assert_eq!(
                    update
                        .layout
                        .iter()
                        .find(|pane| pane.id == quiet)
                        .unwrap()
                        .top,
                    1
                );
                break;
            }
            panes.take_update();
            assert!(Instant::now() < deadline);
            let _ = woken.recv_timeout(Duration::from_millis(10));
        }
        server
            .run(&["set-option", "-w", "pane-border-status", "bottom"])
            .unwrap();
        server
            .run(&[
                "set-hook",
                "-g",
                "after-capture-pane",
                "set-option -g @recovered-geometry 1",
            ])
            .unwrap();
        // The erase's backspace moves the cursor relative to the margin,
        // which needs a capture.
        panes.send_input(quiet, b"\x7f").unwrap();
        while server
            .run(&["show-option", "-gqv", "@recovered-geometry"])
            .unwrap()
            .trim()
            .is_empty()
        {
            assert!(Instant::now() < deadline, "no capture recovered the pane");
            thread::sleep(Duration::from_millis(5));
        }
        while !panes.control.pending.lock().unwrap().is_empty() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
        loop {
            assert_eq!(panes.failure(), None);
            assert!(Instant::now() < deadline);
            if let Some(update) = panes.take_update()
                && let Some((_, screen)) = update.screens.iter().find(|(id, _)| *id == quiet)
            {
                let rectangle = update.layout.iter().find(|pane| pane.id == quiet).unwrap();
                assert_eq!(rectangle.top, 0);
                assert_eq!(
                    (rectangle.cols, rectangle.rows),
                    (screen.cols(), screen.rows())
                );
                assert!((0..screen.cols() - 1).all(|col| screen.cell(0, col).unwrap().0 == "x"));
                break;
            }
            let _ = woken.recv_timeout(Duration::from_millis(10));
        }
    }

    #[test]
    fn input_echo_and_reply_order_survive_input_hooks() {
        let server = TmuxServer::start().unwrap();
        server
            .run(&[
                "set-hook",
                "-g",
                "after-send-keys",
                "display-message -p typed",
            ])
            .unwrap();
        let session = TmuxServer::SESSION;
        server
            .run(&["respawn-pane", "-k", "-t", session, "exec cat"])
            .unwrap();
        let id = server
            .run(&["display-message", "-p", "-t", session, "#{pane_id}"])
            .unwrap();
        let pane = PaneId(id.trim().trim_start_matches('%').parse().unwrap());
        let layout = layout(&server);
        let (panes, woken) = start_panes(&server, &layout);

        panes.send_input(pane, b"hello").unwrap();
        wait_for_row(&panes, &woken, pane, "hello");
        panes.send_input(pane, b" again").unwrap();
        wait_for_row(&panes, &woken, pane, "hello again");
        assert_eq!(panes.failure(), None);
        assert!(!panes.is_finished());
        drop(panes);
        assert!(server.run(&["has-session", "-t", session]).is_ok());
    }

    #[test]
    fn steady_output_runs_zero_prunes_while_layout_change_and_protection_prune() {
        // 1. Unit check: published_layout order & absent terminal skip on 64 panes,
        //    plus prune_terminals honoring recovery protection until released.
        let mut panes_rects = Vec::with_capacity(64);
        let mut terminals = Vec::with_capacity(65);
        for i in 0..64u32 {
            let id = PaneId(100 + i);
            panes_rects.push(layout::Pane {
                id,
                left: (i as u16 % 8) * 10,
                top: (i as u16 / 8) * 5,
                cols: 10,
                rows: 5,
            });
            if i != 31 {
                // Skip pane 131 to verify absent terminals are omitted.
                terminals.push((
                    id,
                    LivePane {
                        terminal: Terminal::new(10, 5, 0).unwrap(),
                        size: (10, 5),
                        offset: ((i as u16 % 8) * 10, (i as u16 / 8) * 5),
                        captured: false,
                        needs_capture: false,
                        recovery_deadline: None,
                        expects_character_start: false,
                        held: None,
                    },
                ));
            }
        }
        // Reverse terminals relative to layout order and add a hidden pane 999.
        terminals.reverse();
        let hidden = PaneId(999);
        terminals.push((
            hidden,
            LivePane {
                terminal: Terminal::new(10, 5, 0).unwrap(),
                size: (10, 5),
                offset: (0, 0),
                captured: false,
                needs_capture: true,
                recovery_deadline: None,
                expects_character_start: false,
                held: None,
            },
        ));
        let mut window = WindowState {
            layout: layout::Change {
                window: 0,
                panes: panes_rects,
            },
            terminals,
            generation: 0,
            geometry_changed: false,
            idle_resize: false,
            drawn_since_layout: false,
            hidden: false,
            settle_at: None,
            inputs: Vec::new(),
            reads: Vec::new(),
            reported: None,
        };
        let layout_out = published_layout(&window);
        assert_eq!(layout_out.len(), 63);
        assert_eq!(layout_out[0].id, PaneId(100));
        assert!(
            layout_out
                .iter()
                .all(|p| p.id != PaneId(131) && p.id != hidden)
        );

        // Protected hidden pane survives pruning; releasing protection removes it.
        prune_terminals(&mut window, Some(hidden));
        assert!(window.terminals.iter().any(|(id, _)| *id == hidden));
        prune_terminals(&mut window, None);
        assert!(!window.terminals.iter().any(|(id, _)| *id == hidden));
        assert_eq!(window.terminals.len(), 63);

        // 2. Live private tmux server: steady output does zero prunes; split/close prunes.
        let server = TmuxServer::start().unwrap();
        let session = TmuxServer::SESSION;
        server
            .run(&["respawn-pane", "-k", "-t", session, "exec cat"])
            .unwrap();
        let id = server
            .run(&["display-message", "-p", "-t", session, "#{pane_id}"])
            .unwrap();
        let pane = PaneId(id.trim().trim_start_matches('%').parse().unwrap());
        let initial = layout(&server);
        let (panes, woken) = start_panes(&server, &initial);
        wait_for_row(&panes, &woken, pane, "");
        let prunes_before = panes.prunes();
        for i in 0..20 {
            panes
                .send_input(pane, format!("burst-line-{i}\r").as_bytes())
                .unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut saw_last = false;
        while !saw_last && Instant::now() < deadline {
            let left = deadline.saturating_duration_since(Instant::now());
            if woken.recv_timeout(left).is_err() {
                break;
            }
            if let Some(update) = panes.take_update() {
                for (id, screen) in update.screens {
                    if id == pane {
                        for row in 0..screen.rows() {
                            let text: String = (0..screen.cols())
                                .filter_map(|col| screen.cell(row, col).map(|(s, _)| s))
                                .collect();
                            if text.trim_end() == "burst-line-19" {
                                saw_last = true;
                            }
                        }
                    }
                }
            }
        }
        assert!(saw_last, "pane never received burst-line-19");
        assert_eq!(
            panes.prunes(),
            prunes_before,
            "steady output must run zero membership-pruning passes"
        );
        server
            .run(&["split-window", "-t", session, "exec sleep 60"])
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while panes.prunes() == prunes_before && Instant::now() < deadline {
            let _ = woken.recv_timeout(Duration::from_millis(50));
            let _ = panes.take_update();
        }
        assert!(panes.prunes() > prunes_before);
    }

    #[test]
    fn published_layout_uses_hashmap_path_above_128_terminals() {
        let missing = PaneId(1050);
        let mut panes_rects = Vec::new();
        let mut terminals = Vec::new();
        for i in 0u32..140 {
            let id = PaneId(1000 + i);
            let left = (i as u16 % 14) * 10;
            let top = (i as u16 / 14) * 5;
            panes_rects.push(layout::Pane {
                id,
                left,
                top,
                cols: 10,
                rows: 5,
            });
            if id != missing {
                terminals.push((
                    id,
                    LivePane {
                        terminal: Terminal::new(10, 5, 0).unwrap(),
                        size: (10, 5),
                        offset: (left, top),
                        captured: false,
                        needs_capture: false,
                        recovery_deadline: None,
                        expects_character_start: false,
                        held: None,
                    },
                ));
            }
        }
        // Reverse terminals relative to layout order and add extra hidden terminals so
        // terminals.len() > 128 exercises the HashMap lookup branch in published_layout.
        terminals.reverse();
        for hidden_id in [PaneId(9001), PaneId(9002)] {
            terminals.push((
                hidden_id,
                LivePane {
                    terminal: Terminal::new(10, 5, 0).unwrap(),
                    size: (10, 5),
                    offset: (0, 0),
                    captured: false,
                    needs_capture: true,
                    recovery_deadline: None,
                    expects_character_start: false,
                    held: None,
                },
            ));
        }
        assert!(terminals.len() > 128);
        let window = WindowState {
            layout: layout::Change {
                window: 0,
                panes: panes_rects,
            },
            terminals,
            generation: 0,
            geometry_changed: false,
            idle_resize: false,
            drawn_since_layout: false,
            hidden: false,
            settle_at: None,
            inputs: Vec::new(),
            reads: Vec::new(),
            reported: None,
        };
        let layout_out = published_layout(&window);
        assert_eq!(layout_out.len(), 139);
        assert!(
            layout_out
                .iter()
                .all(|p| p.id != missing && p.id != PaneId(9001) && p.id != PaneId(9002))
        );
        // Verify exact layout order and geometry for every returned pane.
        let expected_ids: Vec<PaneId> = (0u32..140)
            .map(|i| PaneId(1000 + i))
            .filter(|id| *id != missing)
            .collect();
        let actual_ids: Vec<PaneId> = layout_out.iter().map(|p| p.id).collect();
        assert_eq!(actual_ids, expected_ids);
        for pane in &layout_out {
            let i = pane.id.0 - 1000;
            assert_eq!(pane.left, (i as u16 % 14) * 10);
            assert_eq!(pane.top, (i as u16 / 14) * 5);
            assert_eq!((pane.cols, pane.rows), (10, 5));
        }
    }

    fn blank_snapshot(pane: PaneId, left: u16, cols: u16, rows: u16) -> Snapshot {
        use agent_interface_tmux::recovery::{Modes, PaneState};
        Snapshot {
            pane,
            rows: Vec::new(),
            saved: Vec::new(),
            state: PaneState {
                left,
                top: 0,
                width: cols,
                height: rows,
                history: 0,
                alternate_saved_cursor: None,
                cursor: (0, 0),
                cursor_visible: true,
                scroll_region: (0, rows.saturating_sub(1)),
                tab_stops: Vec::new(),
                modes: Modes {
                    wrap: true,
                    bracketed_paste: Some(false),
                    ..Modes::default()
                },
            },
            pending: Vec::new(),
        }
    }

    #[test]
    fn urgent_input_jumps_ahead_of_noisy_neighbour_output_backlog() {
        use agent_interface_term::input::KeyPress;

        let pane_a = PaneId(1);
        let pane_b = PaneId(2);
        let layout = layout::Change {
            window: 0,
            panes: vec![
                PaneLayout {
                    id: pane_a,
                    left: 0,
                    top: 0,
                    cols: 80,
                    rows: 24,
                },
                PaneLayout {
                    id: pane_b,
                    left: 80,
                    top: 0,
                    cols: 80,
                    rows: 24,
                },
            ],
        };
        let snapshots = vec![
            blank_snapshot(pane_a, 0, 80, 24),
            blank_snapshot(pane_b, 80, 80, 24),
        ];

        // Pre-fill a large noisy-neighbour backlog (48 x 64 KiB = 3 MiB) for pane_b,
        // then queue an urgent keystroke for pane_a BEFORE starting the worker.
        let mut initial_state = State::default();
        let noisy_chunk = b"\x1b[32mnoisy neighbour output line 0123456789\x1b[0m\r\n".repeat(1400);
        for _ in 0..48 {
            initial_state.queued += noisy_chunk.len();
            initial_state
                .queue
                .push_back(Event::Output(pane_b, noisy_chunk.clone()));
        }
        let (reply_tx, reply_rx) = mpsc::channel();
        initial_state.push_urgent_input(InputRequest {
            pane: pane_a,
            input: Input::Key(KeyPress {
                key: "a".into(),
                text: Some("a".into()),
                ..Default::default()
            }),
            reply: reply_tx,
            _reservation: None,
        });
        let shared = Arc::new(Shared {
            state: Mutex::new(initial_state),
            changed: Condvar::new(),
            wake: Mutex::new(None),
        });
        let (cmd_tx, _cmd_rx) = mpsc::channel();
        let control = Arc::new(Control {
            commands: cmd_tx,
            pending: Mutex::new(VecDeque::new()),
        });
        let (ready_tx, ready_rx) = mpsc::channel();
        let worker_shared = Arc::clone(&shared);
        let worker_control = Arc::clone(&control);
        let worker_layout = layout.clone();
        let handle = thread::spawn(move || {
            work(
                &worker_shared,
                &worker_control,
                &worker_layout,
                snapshots,
                1000,
                None,
                &|| {},
                ready_tx,
            );
        });
        ready_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();

        let encoded = reply_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert_eq!(encoded, b"a");
        // Urgent input must have been encoded BEFORE draining all 48 chunks of pane_b.
        let remaining_chunks = shared.lock().queue.len();
        assert!(
            remaining_chunks > 0,
            "pane_a keystroke should encode ahead of pane_b's 3 MiB backlog"
        );

        shared.lock().cancelled = true;
        shared.changed.notify_all();
        handle.join().unwrap();
    }

    #[test]
    fn urgent_input_respects_same_pane_output_and_layout_ordering() {
        let pane_a = PaneId(1);
        let pane_b = PaneId(2);
        let layout = layout::Change {
            window: 0,
            panes: vec![
                PaneLayout {
                    id: pane_a,
                    left: 0,
                    top: 0,
                    cols: 80,
                    rows: 24,
                },
                PaneLayout {
                    id: pane_b,
                    left: 80,
                    top: 0,
                    cols: 80,
                    rows: 24,
                },
            ],
        };
        let snapshots = vec![
            blank_snapshot(pane_a, 0, 80, 24),
            blank_snapshot(pane_b, 80, 80, 24),
        ];

        // Queue: [Output(pane_a: enable bracketed paste), 32x Output(pane_b)],
        // then urgent Paste for pane_a. It must wait for Output(pane_a) so
        // bracketed paste framing is applied, while still jumping ahead of pane_b!
        let mut initial_state = State::default();
        let enable_bp = b"\x1b[?2004h".to_vec();
        initial_state.queued += enable_bp.len();
        initial_state
            .queue
            .push_back(Event::Output(pane_a, enable_bp));
        let noisy_chunk = b"\x1b[32mnoisy neighbour line\x1b[0m\r\n".repeat(1800);
        for _ in 0..32 {
            initial_state.queued += noisy_chunk.len();
            initial_state
                .queue
                .push_back(Event::Output(pane_b, noisy_chunk.clone()));
        }
        let (reply_tx, reply_rx) = mpsc::channel();
        initial_state.push_urgent_input(InputRequest {
            pane: pane_a,
            input: Input::Paste("hello\nworld".into()),
            reply: reply_tx,
            _reservation: None,
        });
        assert_eq!(initial_state.urgent_inputs[0].barrier_seq, 1);

        // Also check layout barrier in State::push_urgent_input.
        let mut barrier_state = State::default();
        barrier_state
            .queue
            .push_back(Event::Output(pane_b, b"noise".to_vec()));
        barrier_state.queue.push_back(Event::Layout(layout.clone()));
        let (tx2, _rx2) = mpsc::channel();
        barrier_state.push_urgent_input(InputRequest {
            pane: pane_a,
            input: Input::Paste("x".into()),
            reply: tx2,
            _reservation: None,
        });
        assert_eq!(barrier_state.urgent_inputs[0].barrier_seq, 2);

        let shared = Arc::new(Shared {
            state: Mutex::new(initial_state),
            changed: Condvar::new(),
            wake: Mutex::new(None),
        });
        let (cmd_tx, _cmd_rx) = mpsc::channel();
        let control = Arc::new(Control {
            commands: cmd_tx,
            pending: Mutex::new(VecDeque::new()),
        });
        let (ready_tx, ready_rx) = mpsc::channel();
        let worker_shared = Arc::clone(&shared);
        let worker_control = Arc::clone(&control);
        let worker_layout = layout.clone();
        let handle = thread::spawn(move || {
            work(
                &worker_shared,
                &worker_control,
                &worker_layout,
                snapshots,
                1000,
                None,
                &|| {},
                ready_tx,
            );
        });
        ready_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();

        let encoded = reply_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert_eq!(
            encoded, b"\x1b[200~hello\nworld\x1b[201~",
            "pane_a input must observe earlier Output(pane_a) enabling bracketed paste"
        );
        let remaining_chunks = shared.lock().queue.len();
        assert!(
            remaining_chunks > 0,
            "pane_a input should still jump ahead of pane_b's remaining backlog after barrier"
        );

        shared.lock().cancelled = true;
        shared.changed.notify_all();
        handle.join().unwrap();
    }

    #[test]
    fn reader_coalesces_consecutive_output_into_queue_back() {
        struct TwoReads(u8);
        impl Read for TwoReads {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let data: &[u8] = match self.0 {
                    0 => b"%output %1 first\n",
                    1 => b"%output %1 second\n",
                    _ => return Ok(0),
                };
                self.0 += 1;
                buf[..data.len()].copy_from_slice(data);
                Ok(data.len())
            }
        }
        let shared = Shared {
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
            wake: Mutex::new(None),
        };
        read(
            &shared,
            TwoReads(0),
            Decoder::new(),
            0,
            None,
            vec![PaneId(1)],
        );
        let state = shared.lock();
        assert_eq!(state.queue.len(), 1);
        assert!(
            matches!(&state.queue[0], Event::Output(PaneId(1), bytes) if bytes == b"firstsecond")
        );
        assert_eq!(state.queued, b"firstsecond".len());
        drop(state);

        // Coalescing must cap each queued Event::Output at OUTPUT_DRAIN_BUDGET
        // so single-pane floods remain bounded per worker drain batch.
        struct FloodReads {
            remaining: usize,
            line: Vec<u8>,
        }
        impl Read for FloodReads {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.remaining == 0 {
                    return Ok(0);
                }
                self.remaining -= 1;
                let n = self.line.len().min(buf.len());
                buf[..n].copy_from_slice(&self.line[..n]);
                Ok(n)
            }
        }
        let payload_len = 60 * 1024;
        let mut line = Vec::with_capacity(payload_len + 16);
        line.extend_from_slice(b"%output %1 ");
        line.resize(line.len() + payload_len, b'x');
        line.push(b'\n');
        let flood_reads = 12; // 720 KiB > OUTPUT_DRAIN_BUDGET (512 KiB)
        let shared = Shared {
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
            wake: Mutex::new(None),
        };
        read(
            &shared,
            FloodReads {
                remaining: flood_reads,
                line,
            },
            Decoder::new(),
            0,
            None,
            vec![PaneId(1)],
        );
        let state = shared.lock();
        assert!(
            state.queue.len() >= 2,
            "flood exceeding OUTPUT_DRAIN_BUDGET must split into multiple queued events"
        );
        let mut total_bytes = 0usize;
        for event in &state.queue {
            let Event::Output(pane, bytes) = event else {
                panic!("expected only Output events");
            };
            assert_eq!(*pane, PaneId(1));
            assert!(
                bytes.len() <= OUTPUT_DRAIN_BUDGET,
                "coalesced Output event ({}) exceeded OUTPUT_DRAIN_BUDGET ({OUTPUT_DRAIN_BUDGET})",
                bytes.len()
            );
            total_bytes += bytes.len();
        }
        assert_eq!(total_bytes, flood_reads * payload_len);
    }

    #[test]
    fn urgent_input_does_not_overtake_queued_geometry_change() {
        use agent_interface_term::input::KeyPress;

        let pane = PaneId(1);
        let layout = layout::Change {
            window: 0,
            panes: vec![PaneLayout {
                id: pane,
                left: 0,
                top: 0,
                cols: 80,
                rows: 24,
            }],
        };
        let mut initial_state = State::default();
        // Geometry subscription reporting a changed extended-keys format (csi-u)
        // triggers needs_capture when applied.
        let geom = Event::Geometry(b"%1/0/0/80/24;/csi-u".to_vec());
        initial_state.queued += geom.size();
        initial_state.queue.push_back(geom);
        let (reply_tx, reply_rx) = mpsc::channel();
        initial_state.push_urgent_input(InputRequest {
            pane,
            input: Input::Key(KeyPress {
                key: "enter".into(),
                shift: true,
                ..Default::default()
            }),
            reply: reply_tx,
            _reservation: None,
        });
        assert_eq!(
            initial_state.urgent_inputs[0].barrier_seq, 1,
            "Event::Geometry must act as a barrier for urgent input"
        );

        let shared = Arc::new(Shared {
            state: Mutex::new(initial_state),
            changed: Condvar::new(),
            wake: Mutex::new(None),
        });
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let control = Arc::new(Control {
            commands: cmd_tx,
            pending: Mutex::new(VecDeque::new()),
        });
        let (ready_tx, ready_rx) = mpsc::channel();
        let worker_shared = Arc::clone(&shared);
        let worker_control = Arc::clone(&control);
        let worker_layout = layout.clone();
        let handle = thread::spawn(move || {
            work(
                &worker_shared,
                &worker_control,
                &worker_layout,
                vec![blank_snapshot(pane, 0, 80, 24)],
                100,
                None,
                &|| {},
                ready_tx,
            );
        });
        ready_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();

        // The worker must apply Event::Geometry first, mark the pane stale, and
        // issue a recovery capture BEFORE encoding the queued urgent key.
        let cmd = cmd_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("worker should issue recovery after Event::Geometry");
        assert!(matches!(
            cmd,
            WriteRequest::Command {
                owner: ReplyOwner::Recovery,
                ..
            }
        ));
        assert!(
            matches!(reply_rx.try_recv(), Err(mpsc::TryRecvError::Empty)),
            "urgent key must not encode before Event::Geometry recovery completes"
        );

        shared.lock().cancelled = true;
        shared.changed.notify_all();
        handle.join().unwrap();
    }

    #[test]
    #[ignore = "headless --release perf benchmark"]
    fn perf_r2_load4_busy_neighbour_input() {
        use agent_interface_term::input::KeyPress;
        use serde_json::json;

        let pane_a = PaneId(1);
        let pane_b = PaneId(2);
        let layout = layout::Change {
            window: 0,
            panes: vec![
                PaneLayout {
                    id: pane_a,
                    left: 0,
                    top: 0,
                    cols: 120,
                    rows: 40,
                },
                PaneLayout {
                    id: pane_b,
                    left: 120,
                    top: 0,
                    cols: 120,
                    rows: 40,
                },
            ],
        };
        // 32 x 64 KiB = 2 MiB of SGR-heavy noisy neighbour output on pane_b.
        let unit = b"\x1b[38;5;196mERR\x1b[0m \x1b[1;34mfn\x1b[0m noisy_neighbour_output_line\r\n";
        let mut chunk = Vec::with_capacity(64 * 1024 + unit.len());
        while chunk.len() < 64 * 1024 {
            chunk.extend_from_slice(unit);
        }
        chunk.truncate(64 * 1024);

        let warmups = 1usize;
        let runs = 7usize;
        let mut fifo_samples = Vec::with_capacity(runs);
        let mut urgent_samples = Vec::with_capacity(runs);

        for iter in 0..(warmups + runs) {
            let order = if iter % 2 == 0 {
                [false, true]
            } else {
                [true, false]
            };
            for urgent in order {
                let snapshots = vec![
                    blank_snapshot(pane_a, 0, 120, 40),
                    blank_snapshot(pane_b, 120, 120, 40),
                ];
                let shared = Arc::new(Shared {
                    state: Mutex::new(State::default()),
                    changed: Condvar::new(),
                    wake: Mutex::new(None),
                });
                let (cmd_tx, _cmd_rx) = mpsc::channel();
                let control = Arc::new(Control {
                    commands: cmd_tx,
                    pending: Mutex::new(VecDeque::new()),
                });
                let (ready_tx, ready_rx) = mpsc::channel();
                let worker_shared = Arc::clone(&shared);
                let worker_control = Arc::clone(&control);
                let worker_layout = layout.clone();
                let handle = thread::spawn(move || {
                    work(
                        &worker_shared,
                        &worker_control,
                        &worker_layout,
                        snapshots,
                        1000,
                        None,
                        &|| {},
                        ready_tx,
                    );
                });
                ready_rx
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                // Drain initial update so the worker is idle before the burst.
                while shared.lock().update.take().is_none() {
                    thread::sleep(Duration::from_millis(1));
                }

                let (reply_tx, reply_rx) = mpsc::channel();
                let req = InputRequest {
                    pane: pane_a,
                    input: Input::Key(KeyPress {
                        key: "k".into(),
                        text: Some("k".into()),
                        ..Default::default()
                    }),
                    reply: reply_tx,
                    _reservation: None,
                };
                let t0 = Instant::now();
                {
                    let mut state = shared.lock();
                    for _ in 0..32 {
                        state.queued += chunk.len();
                        state.queue.push_back(Event::Output(pane_b, chunk.clone()));
                    }
                    if urgent {
                        state.push_urgent_input(req);
                    } else {
                        let ev = Event::Encode(req);
                        state.queued += ev.size();
                        state.queue.push_back(ev);
                    }
                }
                shared.changed.notify_all();
                let encoded = reply_rx
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                assert_eq!(encoded, b"k");

                shared.lock().cancelled = true;
                shared.changed.notify_all();
                handle.join().unwrap();

                if iter >= warmups {
                    if urgent {
                        urgent_samples.push(ms);
                    } else {
                        fifo_samples.push(ms);
                    }
                }
            }
        }
        crate::perf_r2_common::emit_report(
            "perf_r2_load4_busy_neighbour_input/fifo_2mib_backlog",
            warmups,
            &fifo_samples,
            json!({ "backlog_bytes": 32 * 64 * 1024, "mode": "fifo" }),
        );
        crate::perf_r2_common::emit_report(
            "perf_r2_load4_busy_neighbour_input/urgent_2mib_backlog",
            warmups,
            &urgent_samples,
            json!({ "backlog_bytes": 32 * 64 * 1024, "mode": "urgent" }),
        );
    }

    fn screen_text(screen: &Screen) -> String {
        let mut out = String::new();
        for row in 0..screen.rows() {
            for col in 0..screen.cols() {
                if let Some((text, _)) = screen.cell(row, col) {
                    out.push_str(text);
                }
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn fresh_reveal_replaces_stale_pre_hide_slot_with_current_output() {
        let server = TmuxServer::start().unwrap();
        server
            .run(&["respawn-pane", "-k", "-t", TmuxServer::SESSION, "exec cat"])
            .unwrap();
        let layout = layout(&server);
        let pane = layout.panes[0].id;
        let (panes, woken) = start_panes(&server, &layout);
        wait_for_row(&panes, &woken, pane, "");

        // 1. Fill the single waiting update slot (Slot A) and leave it untaken.
        panes.send_input(pane, b"STALE_SLOT_A\r\n").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while panes.shared.lock().update.is_none() {
            assert!(Instant::now() < deadline, "slot A never filled");
            thread::sleep(Duration::from_millis(5));
        }
        // Drain pending wake tokens before hiding.
        while woken.try_recv().is_ok() {}

        // 2. Hide the pane and stream new output B while hidden.
        panes.set_visible(false);
        let copies_at_hide = panes.screen_copies();
        for i in 0..20 {
            let line = format!("HIDDEN_BURST_{i:02}\r\n");
            panes.send_input(pane, line.as_bytes()).unwrap();
        }
        panes.send_input(pane, b"FRESH_REVEAL_B\r\n").unwrap();
        // Wait until tmux has echoed FRESH_REVEAL_B and the worker has drained its queue.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let captured = server
                .run(&["capture-pane", "-p", "-t", TmuxServer::SESSION])
                .unwrap();
            if captured.contains("FRESH_REVEAL_B") && panes.shared.lock().queue.is_empty() {
                break;
            }
            assert!(Instant::now() < deadline, "hidden output did not settle");
            thread::sleep(Duration::from_millis(10));
        }
        thread::sleep(Duration::from_millis(50));
        // Because Slot A stayed full while hidden, the worker performed zero extra copies.
        assert_eq!(
            panes.screen_copies(),
            copies_at_hide,
            "worker copied screens while hidden with a full update slot"
        );

        // 3. Reveal: set_visible(true) must discard stale Slot A and publish FRESH_REVEAL_B
        //    on the VERY FIRST update taken after reveal.
        panes.set_visible(true);
        woken.recv_timeout(Duration::from_secs(5)).unwrap();
        let revealed = panes
            .take_update()
            .expect("set_visible(true) must publish a fresh update");
        let (_, screen) = revealed
            .screens
            .iter()
            .find(|(id, _)| *id == pane)
            .expect("revealed update must include visible pane");
        let text = screen_text(screen);
        assert!(
            text.contains("FRESH_REVEAL_B"),
            "first update after reveal showed stale pre-hide content instead of FRESH_REVEAL_B:\n{text}"
        );
    }

    #[test]
    fn rapid_hide_show_and_hidden_streaming_keep_copies_bounded() {
        let server = TmuxServer::start().unwrap();
        server
            .run(&["respawn-pane", "-k", "-t", TmuxServer::SESSION, "exec cat"])
            .unwrap();
        let layout = layout(&server);
        let pane = layout.panes[0].id;
        let (panes, woken) = start_panes(&server, &layout);
        wait_for_row(&panes, &woken, pane, "");

        // Rapid hide/show transitions must stay consistent and non-blocking.
        for _ in 0..8 {
            panes.set_visible(false);
            panes.set_visible(true);
        }
        // Drain any reveal refresh before entering steady hidden state.
        let _ = woken.recv_timeout(Duration::from_secs(2));
        while panes.take_update().is_some() {}
        while woken.try_recv().is_ok() {}

        panes.set_visible(false);
        let copies_before = panes.screen_copies();
        for i in 0..50 {
            let line = format!("LINE_{i:03}\r\n");
            panes.send_input(pane, line.as_bytes()).unwrap();
        }
        panes.send_input(pane, b"FINAL_BOUNDED_MARKER\r\n").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let captured = server
                .run(&["capture-pane", "-p", "-t", TmuxServer::SESSION])
                .unwrap();
            if captured.contains("FINAL_BOUNDED_MARKER") && panes.shared.lock().queue.is_empty() {
                break;
            }
            assert!(Instant::now() < deadline, "hidden burst did not settle");
            thread::sleep(Duration::from_millis(10));
        }
        thread::sleep(Duration::from_millis(50));
        let hidden_copies = panes.screen_copies() - copies_before;
        assert!(
            hidden_copies <= 1,
            "expected at most 1 worker screen copy across 51 hidden bursts, got {hidden_copies}"
        );

        while woken.try_recv().is_ok() {}
        panes.set_visible(true);
        woken.recv_timeout(Duration::from_secs(5)).unwrap();
        let update = panes.take_update().expect("reveal update");
        let (_, screen) = update.screens.iter().find(|(id, _)| *id == pane).unwrap();
        let text = screen_text(screen);
        assert!(text.contains("FINAL_BOUNDED_MARKER"), "{text}");
    }

    #[test]
    fn shared_close_wakes_hidden_consumer_even_when_update_slot_is_full() {
        let pane = PaneId(1);
        let layout = layout::Change {
            window: 0,
            panes: vec![PaneLayout {
                id: pane,
                left: 0,
                top: 0,
                cols: 80,
                rows: 24,
            }],
        };
        let (wake_tx, wake_rx) = mpsc::channel();
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                hidden: true,
                ..State::default()
            }),
            changed: Condvar::new(),
            wake: Mutex::new(Some(Box::new(move || {
                let _ = wake_tx.send(());
            }))),
        });
        let (cmd_tx, _cmd_rx) = mpsc::channel();
        let control = Arc::new(Control {
            commands: cmd_tx,
            pending: Mutex::new(VecDeque::new()),
        });
        let (ready_tx, ready_rx) = mpsc::channel();
        let worker_shared = Arc::clone(&shared);
        let worker_control = Arc::clone(&control);
        let worker_layout = layout.clone();
        let handle = thread::spawn(move || {
            let wake = || worker_shared.wake();
            work(
                &worker_shared,
                &worker_control,
                &worker_layout,
                vec![blank_snapshot(pane, 0, 80, 24)],
                100,
                None,
                &wake,
                ready_tx,
            );
        });
        ready_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        // Wait for initial Slot A to fill and drain its wake token.
        wake_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(shared.lock().update.is_some());
        while wake_rx.try_recv().is_ok() {}

        // Enqueue output B + final marker while Slot A is full, then close the reader.
        {
            let mut state = shared.lock();
            let ev = Event::Output(pane, b"FINAL_EOF_MARKER\r\n".to_vec());
            state.queued += ev.size();
            state.queue.push_back(ev);
        }
        shared.changed.notify_all();
        // Wait for worker to drain output B into terminal (slot A still blocks publish).
        let deadline = Instant::now() + Duration::from_secs(5);
        while !shared.lock().queue.is_empty() {
            assert!(Instant::now() < deadline, "worker did not drain output B");
            thread::sleep(Duration::from_millis(5));
        }
        // Close reader: Shared::close MUST emit an unconditional wake even though Slot A is full.
        shared.close();
        wake_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("Shared::close did not wake hidden consumer when update slot was full");

        // Drain Slot A -> worker publishes final frame B and exits cleanly.
        let mut last_screen: Option<Screen> = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(upd) = shared.lock().update.take() {
                shared.changed.notify_all();
                if let Some((_, s)) = upd.screens.into_iter().find(|(id, _)| *id == pane) {
                    last_screen = Some(s);
                }
            }
            let finished = {
                let s = shared.lock();
                s.finished && s.update.is_none()
            };
            if finished {
                break;
            }
            wake_rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("worker did not wake with final frame / finished");
        }
        handle.join().unwrap();
        let screen = last_screen.expect("final screen");
        let text = screen_text(&screen);
        assert!(text.contains("FINAL_EOF_MARKER"), "{text}");
    }

    #[test]
    fn restored_live_pane_stays_in_ground_through_write_until_wrap() {
        let pane = PaneId(1);
        let mut live = LivePane::restored(blank_snapshot(pane, 0, 80, 24), 100).unwrap();
        assert!(
            live.terminal.in_ground(),
            "LivePane::restored must start in ground state so write_until_wrap fast path runs"
        );
        live.output(b"\x1b[32mhello\x1b[0m world\r\nsecond line\r\n")
            .unwrap();
        assert!(!live.needs_capture);
        assert!(
            live.terminal.in_ground(),
            "LivePane::restored must remain in ground state after streaming output"
        );
    }

    #[test]
    fn batched_output_drain_preserves_other_panes_bytes_after_non_fatal_error() {
        let pane_a = PaneId(1);
        let pane_b = PaneId(2);
        let layout = layout::Change {
            window: 0,
            panes: vec![
                PaneLayout {
                    id: pane_a,
                    left: 0,
                    top: 0,
                    cols: 80,
                    rows: 24,
                },
                PaneLayout {
                    id: pane_b,
                    left: 80,
                    top: 0,
                    cols: 80,
                    rows: 24,
                },
            ],
        };
        let mut window = WindowState {
            layout,
            terminals: vec![
                (
                    pane_a,
                    LivePane::restored(blank_snapshot(pane_a, 0, 80, 24), 100).unwrap(),
                ),
                (
                    pane_b,
                    LivePane::restored(blank_snapshot(pane_b, 80, 80, 24), 100).unwrap(),
                ),
            ],
            geometry_changed: false,
            settle_at: None,
            idle_resize: false,
            drawn_since_layout: false,
            hidden: false,
            generation: 0,
            inputs: Vec::new(),
            reads: Vec::new(),
            reported: None,
        };
        let shared = Shared {
            state: Mutex::new(State {
                transport_failure: Some("control client closed".into()),
                ..State::default()
            }),
            changed: Condvar::new(),
            wake: Mutex::new(None),
        };
        let (cmd_tx, _cmd_rx) = mpsc::channel();
        let control = Control {
            commands: cmd_tx,
            pending: Mutex::new(VecDeque::new()),
        };
        let (recovery, _) = Recovery::start(pane_a, 100, None);
        let mut recovering = Some((
            recovery,
            Instant::now() + Duration::from_secs(5),
            0,
            Leftover::default(),
        ));
        let mut capture_unavailable = false;
        let mut changed = Vec::new();
        let mut drain_buf = vec![
            (pane_a, b"err_trigger".to_vec()),
            (pane_b, b"PANE_B_FINAL_SURVIVED\r\n".to_vec()),
        ];

        let (state, fatal) = drain_output_batch(
            &shared,
            &mut drain_buf,
            &mut window,
            &mut recovering,
            &mut capture_unavailable,
            &mut changed,
            |pane, bytes, window, recovering, changed| {
                if pane == pane_a {
                    return Err("simulated recovery error".into());
                }
                apply(
                    Event::Output(pane, bytes),
                    window,
                    recovering,
                    &control,
                    100,
                    changed,
                )
                .map(|_| ())
            },
        );
        assert!(!fatal, "transport_failure recovery error must be non-fatal");
        assert!(capture_unavailable);
        assert!(recovering.is_none());
        assert!(state.failure.is_none());
        assert!(changed.contains(&pane_b));
        drop(state);

        let mut screen = Screen::default();
        window
            .terminals
            .iter_mut()
            .find(|(id, _)| *id == pane_b)
            .unwrap()
            .1
            .terminal
            .read_screen(&mut screen)
            .unwrap();
        let text = screen_text(&screen);
        assert!(
            text.contains("PANE_B_FINAL_SURVIVED"),
            "remaining drained output for pane_b was lost:\n{text}"
        );
    }
}
