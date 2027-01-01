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

use agent_interface_term::{
    Screen, Terminal,
    input::{Input, stream_paste},
};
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

const PASTE_MODE_UNKNOWN: &str = "Multiline paste is unavailable until the terminal reports its paste mode; use a newer tmux server or wait for the shell to enable bracketed paste.";
pub(crate) const NOTE_WOULD_RUN: &str = "The note was not dropped: this program would run its first line at once. Drop it at a prompt that takes pasted text, such as an agent's.";

/// All that [`paste_refused`] says.
pub(crate) const PASTE_REFUSALS: [&str; 2] = [PASTE_MODE_UNKNOWN, NOTE_WOULD_RUN];

/// Why a multiline paste or dropped note is refused: the pane does not yet know
/// whether bracketed paste is active, or a dropped note targets a program that
/// does not take bracketed paste so its first line would run on its own.
pub(crate) fn paste_refused(
    placed: bool,
    has_newline: bool,
    terminal: &Terminal,
) -> Option<&'static str> {
    if !has_newline {
        return None;
    }
    match terminal.modes().ok()?.bracketed_paste {
        Some(true) => None,
        Some(false) if placed => Some(NOTE_WOULD_RUN),
        Some(false) => None,
        None => Some(PASTE_MODE_UNKNOWN),
    }
}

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
    /// The update that was waiting when a hidden tile was shown: dropped
    /// once a fresh one is made, or handed over if the client exits first.
    revealed: Option<Update>,
    /// Screens the user interface no longer needs, for the worker to reuse.
    spare: Vec<Screen>,
    /// Whether the client has exited: the reader has queued everything it
    /// will.
    closed: bool,
    /// A hidden desktop tile can wait for a fresh snapshot until it is shown.
    hidden: bool,
    /// Showing a hidden tile requested a fresh copy of visible panes.
    reveal_refresh: bool,
    /// Whether the panes are being dropped, so pending work is abandoned.
    cancelled: bool,
    /// The owned child has exited, after any ordered detach command.
    detached: bool,
    /// Whether the worker has stopped, after handing over every change, or
    /// because the panes are being dropped.
    finished: bool,
    failure: Option<String>,
    /// What is said of typed input that was not sent, or only in part.
    unsent: Option<&'static str>,
    /// A pipe failure is reported without abandoning already queued output.
    transport_failure: Option<String>,
    /// Panes tmux no longer found in the window, until new input for one that
    /// is back.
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
    Read(ReadRequest),
}

impl Event {
    fn size(&self) -> usize {
        match self {
            Self::Output(_, bytes) => bytes.len(),
            Self::Reply(reply) => reply.lines.iter().map(Vec::len).sum(),
            Self::Layout(change) => change.panes.len() * std::mem::size_of::<PaneLayout>(),
            Self::Geometry(value) => value.len(),
            Self::Read(_) => 0,
        }
    }
}

enum InputOp {
    Encode(Input),
    PreparePaste { placed: bool, has_newline: bool },
}

impl InputOp {
    fn size(&self) -> usize {
        match self {
            Self::Encode(input) => input.size(),
            Self::PreparePaste { .. } => 0,
        }
    }
}

enum EncodedInput {
    Bytes(Vec<u8>),
    Paste { bracketed: bool },
}

struct InputRequest {
    pane: PaneId,
    op: InputOp,
    reply: mpsc::Sender<Result<EncodedInput, String>>,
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
        self.queued += request.op.size() + std::mem::size_of::<InputRequest>();
        self.urgent_inputs.push_back(UrgentInput {
            barrier_seq,
            request,
        });
    }

    /// Whether the client takes no more input.
    fn lost(&self) -> bool {
        self.closed
            || self.cancelled
            || self.finished
            || self.failure.is_some()
            || self.transport_failure.is_some()
    }

    /// The answer to input that did not reach tmux whole. `said` of typed input
    /// stays for all that comes after it. A scroll or a click loses nothing,
    /// and leaves what was said before it.
    fn undelivered(&mut self, typed: bool, said: &'static str) -> io::Result<()> {
        if typed {
            self.unsent.get_or_insert(said);
        }
        match self.unsent {
            Some(said) => Err(io::Error::other(said)),
            None => Ok(()),
        }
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
        let size = urgent.request.op.size() + std::mem::size_of::<InputRequest>();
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
                if let InputOp::PreparePaste {
                    placed,
                    has_newline,
                } = &request.op
                    && let Some(why) = paste_refused(*placed, *has_newline, &terminal.terminal)
                {
                    let _ = request.reply.send(Err(why.into()));
                    return false;
                }
                let before = terminal.terminal.scrolled_row();
                let result = match &request.op {
                    InputOp::Encode(input) => terminal
                        .terminal
                        .encode_input(input)
                        .map(EncodedInput::Bytes)
                        .map_err(|e| e.to_string()),
                    InputOp::PreparePaste {
                        placed,
                        has_newline,
                    } => terminal
                        .terminal
                        .prepare_paste(*placed, *has_newline)
                        .map(|bracketed| EncodedInput::Paste { bracketed })
                        .map_err(|e| e.to_string()),
                };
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
    /// Showing it sets aside any stale pre-hide update until fresh current
    /// screens replace it, and wakes the worker to publish them (or resume a
    /// deferred snapshot).
    pub(crate) fn set_visible(&self, visible: bool) {
        let mut state = self.shared.lock();
        let hidden = !visible;
        if state.hidden != hidden {
            state.hidden = hidden;
            if visible {
                if !state.closed && !state.finished {
                    if let Some(stale) = state.update.take() {
                        if state.revealed.is_none() {
                            state.revealed = Some(stale);
                        } else {
                            state
                                .spare
                                .extend(stale.screens.into_iter().map(|(_, screen)| screen));
                        }
                    }
                    state.reveal_refresh = true;
                }
                self.shared.changed.notify_all();
            }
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
        self.send_input_locked(pane, bytes, &mut false)
    }

    /// `begun` is set once the client was sent any of it. An error is
    /// `NotConnected`, or `TimedOut`, if the connection is lost.
    fn send_input_locked(&self, pane: PaneId, bytes: &[u8], begun: &mut bool) -> io::Result<()> {
        let lost = |why: String| io::Error::new(io::ErrorKind::NotConnected, why);
        for chunk in bytes.chunks(INPUT_CHUNK) {
            {
                let state = self.shared.lock();
                if state.closed || state.cancelled {
                    return Err(lost("the control client has exited".into()));
                }
                if state.gone.contains(&pane) {
                    return Err(io::Error::other(format!("pane %{} has exited", pane.0)));
                }
                if let Some(failure) = state
                    .transport_failure
                    .as_deref()
                    .or(state.failure.as_deref())
                {
                    return Err(lost(failure.into()));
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
                    return Err(error);
                }
                return Err(lost(error.to_string()));
            }
            *begun = true;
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
        let typed = matches!(input, Input::Key(_) | Input::Paste(_) | Input::Place(_));
        let (op, paste_text) = match input {
            Input::Paste(text) => (
                InputOp::PreparePaste {
                    placed: false,
                    has_newline: text.contains(['\r', '\n']),
                },
                Some(text),
            ),
            Input::Place(text) => (
                InputOp::PreparePaste {
                    placed: true,
                    has_newline: text.contains(['\r', '\n']),
                },
                Some(text),
            ),
            other => (InputOp::Encode(other), None),
        };
        let (reply, encoded) = mpsc::channel();
        let request = InputRequest {
            pane,
            op,
            reply,
            // Hold a copy on the request in case preparing times out while
            // still queued, and keep `reservation` alive until streaming ends.
            _reservation: reservation.clone(),
        };
        {
            let mut state = self.shared.lock();
            if state.lost() {
                return state.undelivered(typed, crate::view::remote::NOT_SENT);
            }
            state.push_urgent_input(request);
        }
        self.shared.changed.notify_all();
        let encoded = match encoded.recv_timeout(crate::seed::TIMEOUT) {
            Ok(encoded) => encoded,
            Err(error) => {
                // Nothing is written yet. A connection that is only slow can
                // still take what comes next, so its error is not kept.
                let mut state = self.shared.lock();
                if state.lost() || error == mpsc::RecvTimeoutError::Disconnected {
                    return state.undelivered(typed, crate::view::remote::NOT_SENT);
                }
                let error = format!("Waiting for input encoding: {error}");
                return Err(io::Error::other(error));
            }
        };
        let encoded = encoded.map_err(io::Error::other)?;
        let mut begun = false;
        let sent = {
            let _input = self.input.lock().unwrap_or_else(|e| e.into_inner());
            match (encoded, paste_text) {
                (EncodedInput::Bytes(bytes), None) => {
                    self.send_input_locked(pane, &bytes, &mut begun)
                }
                (EncodedInput::Paste { bracketed }, Some(text)) => {
                    stream_paste(&text, bracketed, |chunk| {
                        self.send_input_locked(pane, chunk, &mut begun)
                    })
                }
                _ => unreachable!("worker reply matches queued input operation"),
            }
        };
        let said = match sent {
            // tmux may have read what was written before the client ended.
            Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                crate::view::remote::SENT_IN_PART
            }
            Err(error) if error.kind() == io::ErrorKind::NotConnected => {
                if begun {
                    crate::view::remote::SENT_IN_PART
                } else {
                    crate::view::remote::NOT_SENT
                }
            }
            sent => return sent,
        };
        self.shared.lock().undelivered(typed, said)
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
    /// `window-size` option, counting this client from now on. By default the
    /// client used last decides, and of what a control client does tmux counts
    /// only a change of session as use, neither its size nor its keys. So this
    /// one switches to the session it is in, then says its size: the other way
    /// round, the windows would take it only at the next change of size. `-E`
    /// keeps the session's environment, from which tmux would take what this
    /// client lacks. Only the session's current window counts it as used.
    pub fn set_size(&self, cols: u16, rows: u16) -> io::Result<()> {
        let mut state = self.shared.lock();
        // A shown tile reflows at its own width; only the release on hide or
        // close keeps an agent at least as wide as its session default.
        let size = (cols.max(1), rows.max(1));
        let command = format!(
            "switch-client -E ; refresh-client -f '!ignore-size' -C {}x{}",
            size.0, size.1
        );
        let line = match (state.agent_default, self.source) {
            (Some(_), Some((session, _))) => {
                format!("if-shell -F '#{{==:#{{session_id}},${session}}}' {{ {command} }}\n")
            }
            _ => format!("{command}\n"),
        };
        self.control.send(&line, ReplyOwner::GuardedSize)?;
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
    let mut hidden_unpublished = false;
    window.hidden = hidden;
    loop {
        if state.cancelled || state.failure.is_some() {
            break;
        }
        let mut wake_reader = false;
        while let Some(request) = state.pop_ready_urgent_input() {
            window.idle_resize = false;
            // A pane can come back from another window under its own ID. Only
            // new input goes to it: the rest of a cut paste stays refused.
            if window.layout.panes.iter().any(|p| p.id == request.pane) {
                state.gone.retain(|gone| *gone != request.pane);
            }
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
        if (!state.hidden || state.closed)
            && !window.geometry_changed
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
            if let Some(waiting) = state.update.as_mut() {
                changed.retain(|pane| !joining.contains(pane));
                waiting.screens.extend(copies);
            } else {
                // Taken meanwhile: the panes stay changed, and the next
                // update carries them.
                spare.extend(copies.into_iter().map(|(_, screen)| screen));
            }
            state.spare.extend(spare);
        } else if !state.cancelled
            && matches!(state.queue.front(), Some(Event::Output(..)))
            && !state.has_ready_urgent_input()
            && (state.hidden
                || state.update.is_some()
                || drained_since_publish < OUTPUT_DRAIN_BUDGET)
        {
            drain_buf.clear();
            let budget = if state.hidden || state.update.is_some() {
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
            if !state.hidden && state.update.is_none() {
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
            if state.hidden && !changed.is_empty() {
                hidden_unpublished = true;
            }
            if fatal {
                break;
            }
        } else if (!state.hidden || state.closed)
            && (!changed.is_empty() || window.geometry_changed)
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
            state.update = Some(Update {
                layout: published_layout(&window),
                screens: update,
            });
            if let Some(replaced) = state.revealed.take() {
                state
                    .spare
                    .extend(replaced.screens.into_iter().map(|(_, screen)| screen));
            }
            window.geometry_changed = false;
            window.drawn_since_layout = false;
            hidden_unpublished = false;
            drained_since_publish = 0;
            drop(state);
            wake();
            state = shared.lock();
        } else if !state.cancelled
            && let Some(event) = state.queue.pop_front()
        {
            state.queue_head_seq += 1;
            state.queued = state.queued.saturating_sub(event.size());
            let layout_event =
                matches!(&event, Event::Layout(change) if change.window == window.layout.window);
            let geometry_mutation =
                layout_event || matches!(&event, Event::Geometry(value) if !window.holds(value));
            let snapshot_before_resize =
                state.hidden && hidden_unpublished && geometry_mutation && window.ready();
            let mut pre_resize_spare = if snapshot_before_resize {
                std::mem::take(&mut state.spare)
            } else {
                Vec::new()
            };
            let wake_reader = state.reader_waiting && state.queued <= QUEUE_LIMIT;
            drop(state);
            if wake_reader {
                shared.changed.notify_all();
            }
            if snapshot_before_resize {
                let ids: Vec<PaneId> = window.layout.panes.iter().map(|p| p.id).collect();
                let snapshot = window.copy_screens(ids, &mut pre_resize_spare);
                let mut state = shared.lock();
                state.spare.extend(pre_resize_spare);
                if let Ok(screens) = snapshot {
                    if let Some(older) = state.update.take() {
                        state
                            .spare
                            .extend(older.screens.into_iter().map(|(_, screen)| screen));
                    }
                    if let Some(replaced) = state.revealed.replace(Update {
                        layout: published_layout(&window),
                        screens,
                    }) {
                        state
                            .spare
                            .extend(replaced.screens.into_iter().map(|(_, screen)| screen));
                    }
                    hidden_unpublished = false;
                }
            }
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
            if state.hidden && !geometry_mutation && !changed.is_empty() {
                hidden_unpublished = true;
            }
            if layout_event || missing_retired || (had_recovery && recovering.is_none()) {
                let protected = recovering.as_ref().map(|(r, _, _, _)| r.pane());
                prune_terminals(&mut window, protected);
            }
        } else if state.cancelled
            || (state.closed
                && state.queue.is_empty()
                && state.urgent_inputs.is_empty()
                && changed.is_empty()
                && recovering.is_none())
        {
            // Once the client has exited, the last changes still wait for the
            // user interface to take the update before them. An update set
            // aside when the tile was shown, which nothing replaced, is the
            // newest frame there is.
            state.finished = true;
            if state.update.is_none() {
                state.update = state.revealed.take();
            }
            drop(state);
            wake();
            return;
        } else if state.has_ready_urgent_input() {
            // It came while the lock was free, so its notice is over.
            continue;
        } else if let Some((_, deadline, _, _)) = &recovering {
            if state.closed {
                state
                    .transport_failure
                    .get_or_insert_with(|| "control client exited during pane recovery".into());
                capture_unavailable = true;
                recovering = None;
                prune_terminals(&mut window, None);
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
                drop(locked);
                had_recovery = false;
            } else {
                drop(locked);
            }
        }
    }
    let state = shared.lock();
    if had_recovery && recovering.is_none() {
        prune_terminals(window, None);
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

#[cfg(all(test, not(feature = "skip-shell-tests")))]
mod tests {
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

    /// Commands that wait for a writer that never takes them. The real writer
    /// ends with this, so that `panes`, dropped after it, does not wait for it.
    struct HeldCommands {
        writer: Arc<Control>,
        held: mpsc::Receiver<WriteRequest>,
    }

    impl Drop for HeldCommands {
        fn drop(&mut self) {
            let _ = self.writer.commands.send(WriteRequest::Close);
        }
    }

    impl HeldCommands {
        /// Takes the next input, to answer it as the writer would.
        fn next_input(&self) -> mpsc::Sender<io::Result<()>> {
            match self.held.recv_timeout(Duration::from_secs(5)) {
                Ok(WriteRequest::Command {
                    sent: Some(sent), ..
                }) => sent,
                _ => panic!("no input was handed to the writer"),
            }
        }
    }

    fn hold_commands(panes: &mut Panes) -> HeldCommands {
        let (commands, held) = mpsc::channel();
        let control = Arc::new(Control {
            commands,
            pending: Mutex::new(VecDeque::new()),
        });
        let writer = std::mem::replace(&mut panes.control, control);
        HeldCommands { writer, held }
    }

    #[test]
    fn a_timed_out_input_terminates_its_client_before_returning() {
        let server = TmuxServer::start().unwrap();
        let layout = layout(&server);
        let (mut panes, _woken) = start_panes(&server, &layout);
        // Hold the command before acknowledgement, independent of the OS
        // pipe capacity or the server resuming a stopped control client.
        let _held = hold_commands(&mut panes);
        let pane = layout.panes[0].id;
        let error = panes.send_input(pane, b"timed-out input").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(panes.client.lock().unwrap().try_wait().unwrap().is_some());
        assert!(panes.failure().unwrap().contains("timed out writing"));
        assert!(panes.send_input(pane, b"later").is_err());
        server
            .run(&["has-session", "-t", TmuxServer::SESSION])
            .unwrap();
    }

    #[test]
    fn typed_input_that_timed_out_may_have_arrived_in_part() {
        let server = TmuxServer::start().unwrap();
        let layout = layout(&server);
        let (mut panes, _woken) = start_panes(&server, &layout);
        let _held = hold_commands(&mut panes);
        let pane = layout.panes[0].id;
        // Neither the next key nor a wheel says that it was not sent.
        let said = [
            Input::Paste("typed".into()),
            Input::Paste("later".into()),
            Input::Wheel(Default::default(), -1),
        ]
        .map(|input| panes.send_reserved_input(pane, input, None));
        for said in said {
            assert_eq!(
                said.unwrap_err().to_string(),
                crate::view::remote::SENT_IN_PART
            );
        }
    }

    fn wait_until_closed(panes: &Panes) {
        let (state, _) = panes
            .shared
            .changed
            .wait_timeout_while(panes.shared.lock(), Duration::from_secs(5), |state| {
                !state.closed
            })
            .unwrap();
        assert!(state.closed, "the end of the client was not seen");
    }

    /// What is said of a paste, and of the input after it, whose client ends
    /// before or after the first part was written, with the second to come.
    fn said_of_a_cut_paste(first_part_written: bool) -> [Result<(), String>; 3] {
        let server = TmuxServer::start().unwrap();
        let layout = layout(&server);
        let (mut panes, _woken) = start_panes(&server, &layout);
        let held = hold_commands(&mut panes);
        let pane = layout.panes[0].id;
        let paste = Input::Paste("x".repeat(2 * INPUT_CHUNK));
        let cut = thread::scope(|scope| {
            let sending = scope.spawn(|| panes.send_reserved_input(pane, paste, None));
            let sent = held.next_input();
            panes.client.lock().unwrap().kill().unwrap();
            wait_until_closed(&panes);
            if first_part_written {
                sent.send(Ok(())).unwrap();
            } else {
                // As a writer that stops leaves what it has not written.
                drop(sent);
            }
            sending.join().unwrap()
        });
        let later = panes.send_reserved_input(pane, Input::Paste("later".into()), None);
        let wheel = panes.send_reserved_input(pane, Input::Wheel(Default::default(), -1), None);
        [cut, later, wheel].map(|said| said.map_err(|error| error.to_string()))
    }

    #[test]
    fn a_paste_cut_by_the_end_of_its_client_may_have_arrived_in_part() {
        // Neither the next key nor a wheel says that it was not sent.
        let said = crate::view::remote::SENT_IN_PART;
        assert_eq!(
            said_of_a_cut_paste(true),
            [(); 3].map(|()| Err(said.into()))
        );
    }

    #[test]
    fn a_paste_whose_client_ended_before_its_first_part_was_not_sent() {
        let said = crate::view::remote::NOT_SENT;
        assert_eq!(
            said_of_a_cut_paste(false),
            [(); 3].map(|()| Err(said.into()))
        );
    }

    #[test]
    fn a_wheel_before_the_end_is_seen_keeps_what_was_said_of_a_cut_paste() {
        let server = TmuxServer::start().unwrap();
        let layout = layout(&server);
        let (mut panes, _woken) = start_panes(&server, &layout);
        let held = hold_commands(&mut panes);
        let pane = layout.panes[0].id;
        let paste = Input::Paste("x".repeat(2 * INPUT_CHUNK));
        // The writer finds the pipe broken before the reader sees its end.
        let cut = thread::scope(|scope| {
            let sending = scope.spawn(|| panes.send_reserved_input(pane, paste, None));
            held.next_input().send(Ok(())).unwrap();
            let broken = io::ErrorKind::BrokenPipe.into();
            held.next_input().send(Err(broken)).unwrap();
            sending.join().unwrap()
        });
        let wheel = panes.send_reserved_input(pane, Input::Wheel(Default::default(), -1), None);
        assert!(!panes.closed());
        for said in [cut, wheel] {
            assert_eq!(
                said.map_err(|error| error.to_string()),
                Err(crate::view::remote::SENT_IN_PART.into())
            );
        }
    }

    #[test]
    fn a_paste_its_worker_ends_without_answering_was_not_sent() {
        let server = TmuxServer::start().unwrap();
        let layout = layout(&server);
        let (mut panes, _woken) = start_panes(&server, &layout);
        // No worker serves this state, so the paste waits until it is dropped
        // here, as by a worker that ends with its client.
        panes.shutdown();
        panes.shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
            wake: Mutex::new(None),
        });
        let pane = layout.panes[0].id;
        let paste = Input::Paste("typed".into());
        let said = thread::scope(|scope| {
            let sending = scope.spawn(|| panes.send_reserved_input(pane, paste, None));
            let (mut state, _) = panes
                .shared
                .changed
                .wait_timeout_while(panes.shared.lock(), Duration::from_secs(5), |state| {
                    state.urgent_inputs.is_empty()
                })
                .unwrap();
            assert!(!state.urgent_inputs.is_empty(), "the paste was not queued");
            state.urgent_inputs.clear();
            drop(state);
            sending.join().unwrap()
        });
        assert_eq!(
            said.map_err(|error| error.to_string()),
            Err(crate::view::remote::NOT_SENT.into())
        );
    }

    #[test]
    fn a_client_that_has_gone_says_only_of_typed_input_that_it_was_not_sent() {
        let server = TmuxServer::start().unwrap();
        let layout = layout(&server);
        let (panes, _woken) = start_panes(&server, &layout);
        let pane = layout.panes[0].id;
        panes.shutdown();
        let wheel = || {
            let wheel = Input::Wheel(Default::default(), -1);
            panes.send_reserved_input(pane, wheel, None)
        };
        wheel().expect("a wheel over the last screen says nothing");
        let typed = panes.send_reserved_input(pane, Input::Paste("typed".into()), None);
        // The next wheel does not take back what was said of it.
        for said in [typed, wheel()] {
            assert_eq!(said.unwrap_err().to_string(), crate::view::remote::NOT_SENT);
        }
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
    fn the_client_that_says_its_size_last_sizes_the_session() {
        let server = TmuxServer::start().unwrap();
        let layout = layout(&server);
        let (here, _) = start_panes(&server, &layout);
        let (elsewhere, _) = start_panes(&server, &layout);
        let size = || {
            let format = "#{window_width}x#{window_height}";
            server
                .run(&["display-message", "-p", "-t", TmuxServer::SESSION, format])
                .unwrap()
        };
        let takes = |panes: &Panes, (cols, rows): (u16, u16)| {
            panes.set_size(cols, rows).unwrap();
            let wanted = format!("{cols}x{rows}");
            let deadline = Instant::now() + Duration::from_secs(5);
            while size().trim() != wanted {
                assert!(Instant::now() < deadline, "{} for {wanted}", size());
                thread::sleep(Duration::from_millis(10));
            }
        };
        takes(&here, (120, 40));
        takes(&elsewhere, (80, 24));
        // Back at the first one, whose own size has not changed.
        takes(&here, (120, 40));
        takes(&elsewhere, (80, 24));
        assert_eq!(here.failure(), None);
    }

    #[test]
    fn an_agents_session_takes_its_size_and_keeps_its_environment() {
        let server = TmuxServer::start().unwrap();
        let session = TmuxServer::SESSION;
        let shown = |format| {
            server
                .run(&["display-message", "-p", "-t", session, format])
                .unwrap()
        };
        // What a pane opened in the session later is given.
        server
            .run(&["set-environment", "-t", session, "SSH_AUTH_SOCK", "/kept"])
            .unwrap();
        let (panes, _woken) = start_panes_in(
            &server,
            &layout(&server),
            Some(shown("#{session_id}").trim()[1..].parse().unwrap()),
        );
        let (elsewhere, _) = start_panes(&server, &layout(&server));
        // Its size is said on the condition that this is still its session.
        panes.set_agent_default(Some((100, 30)));
        for (panes, (cols, rows)) in [
            (&panes, (120, 40)),
            (&elsewhere, (80, 24)),
            (&panes, (120, 40)),
        ] {
            panes.set_size(cols, rows).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while shown("#{window_width}x#{window_height}").trim() != format!("{cols}x{rows}") {
                assert!(Instant::now() < deadline, "not {cols}x{rows}");
                thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(panes.failure(), None);
        }
        assert_eq!(
            server
                .run(&["show-environment", "-t", session, "SSH_AUTH_SOCK"])
                .unwrap()
                .trim(),
            "SSH_AUTH_SOCK=/kept"
        );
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

    /// Another client can move a pane to a window of its own and back.
    #[test]
    fn a_pane_joined_back_takes_input_again() {
        let server = TmuxServer::start().unwrap();
        let session = server
            .run(&[
                "display-message",
                "-p",
                "-t",
                TmuxServer::SESSION,
                "#{session_id}",
            ])
            .unwrap();
        let split = ["split-window", "-d", "-t", TmuxServer::SESSION, "exec cat"];
        server.run(&split).unwrap();
        let initial = layout(&server);
        let [stays, moved] = [0, 1].map(|index| initial.panes[index].id);
        let session = session.trim()[1..].parse().unwrap();
        let (panes, woken) = start_panes_in(&server, &initial, Some(session));
        let [beside, away] = [stays, moved].map(|pane| format!("%{}", pane.0));

        server.run(&["break-pane", "-d", "-s", &away]).unwrap();
        // As input on its way while the pane leaves: tmux refuses it.
        panes.send_input(moved, b"lost").unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !panes.shared.lock().gone.contains(&moved) {
            assert!(Instant::now() < deadline, "tmux took the input");
            thread::sleep(Duration::from_millis(10));
        }

        let wait_until_shown = |shown: bool| {
            while !panes
                .take_update()
                .is_some_and(|update| update.layout.iter().any(|pane| pane.id == moved) == shown)
            {
                assert!(Instant::now() < deadline, "not seen: shown {shown}");
                let _ = woken.recv_timeout(Duration::from_millis(20));
            }
        };
        wait_until_shown(false);
        let join = ["join-pane", "-d", "-s", &away, "-t", &beside];
        server.run(&join).unwrap();
        wait_until_shown(true);
        // The rest of what was cut does not follow, without its middle.
        let rest = panes.send_input(moved, b"rest").unwrap_err();
        assert_eq!(rest.to_string(), format!("pane {away} has exited"));
        let typed = panes.send_reserved_input(moved, Input::Paste("typed".into()), None);
        assert_eq!(typed.map_err(|error| error.to_string()), Ok(()));
        wait_for_row(&panes, &woken, moved, "typed");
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

    /// Nothing else wakes the worker in a quiet terminal.
    #[test]
    fn input_that_follows_a_scroll_at_once_is_not_left_waiting() {
        use agent_interface_term::input::Scroll;
        let server = TmuxServer::start().unwrap();
        let layout = layout(&server);
        let (panes, _woken) = start_panes(&server, &layout);
        let pane = layout.panes[0].id;
        for nth in 0..200 {
            // At the bottom already, so it moves nothing and sends nothing.
            let said = panes.send_reserved_input(pane, Input::Scroll(Scroll::Bottom), None);
            assert!(said.is_ok(), "input {nth}: {said:?}");
        }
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
        // Attach once the program has asked for extended keys. tmux before 3.5
        // cannot say that it did, but a request seen live would be answered in
        // xterm's own form, which is of another length.
        let deadline = Instant::now() + Duration::from_secs(10);
        while !server
            .run(&["capture-pane", "-p", "-t", TmuxServer::SESSION])
            .unwrap()
            .starts_with("arrow-ready")
        {
            assert!(Instant::now() < deadline, "the program never started");
            thread::sleep(Duration::from_millis(10));
        }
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
            .send_reserved_input(
                pane,
                Input::Mouse(pointer, MouseAction::Press(Button::Left)),
                None,
            )
            .unwrap();
        panes
            .send_reserved_input(
                pane,
                Input::Mouse(pointer, MouseAction::Release(Button::Left)),
                None,
            )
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

    /// A hidden pane's waiting frame, made stale by a resize, is still shown
    /// once the pane is revealed if its client exits before a fresh capture.
    #[test]
    fn a_revealed_pane_keeps_its_newest_frame_when_the_client_exits_before_recapture() {
        let server = TmuxServer::start().unwrap();
        let signal = server.shell_command(&["wait-for", "-S", "raw"]);
        // The pane prints what it is sent, unechoed. A full row leaves its
        // cursor at the margin, a pane only tmux's capture draws.
        server
            .run(&[
                "respawn-pane",
                "-k",
                "-t",
                TmuxServer::SESSION,
                &format!("stty raw -echo; {signal}; exec cat"),
            ])
            .unwrap();
        server.run(&["wait-for", "raw"]).unwrap();
        let initial = layout(&server);
        let pane = initial.panes[0].id;
        let cols = usize::from(initial.panes[0].cols);
        let (older, newer) = ("A".repeat(cols), "B".repeat(cols));
        // Attached with its cursor at the margin, and after each capture.
        let target = format!("%{}", pane.0);
        server
            .run(&["send-keys", "-t", &target, "-l", &older])
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while server
            .run(&["display-message", "-p", "-t", &target, "#{cursor_x}"])
            .unwrap()
            .trim()
            != cols.to_string()
        {
            assert!(Instant::now() < deadline, "the row never filled");
        }
        let (panes, woken) = start_panes(&server, &initial);
        wait_for_row(&panes, &woken, pane, &older);
        let row = |screen: &Screen| -> String {
            (0..screen.cols())
                .filter_map(|col| screen.cell(0, col).map(|(text, _)| text.to_owned()))
                .collect()
        };
        let wait = |what: &str, done: &dyn Fn(&State) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !done(&panes.shared.lock()) {
                assert!(Instant::now() < deadline, "{what}");
                thread::yield_now();
            }
        };

        // Seed an older pending pre-hide update so reveal must not overwrite
        // the newer coherent pre-resize snapshot with the older waiting frame.
        {
            let mut state = panes.shared.lock();
            assert!(state.update.is_none());
            state.update = Some(Update {
                layout: initial.panes.clone(),
                screens: vec![(pane, Screen::default())],
            });
        }

        // Hidden, the pane's newer output is drained into its terminal without
        // copying screens or waking the UI; read_rows confirms it is current.
        panes.set_visible(false);
        panes
            .send_input(pane, format!("\r{newer}").as_bytes())
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let current = panes.read_rows(pane, 0..1).unwrap();
            if row(&current) == newer {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the newer output was not drained"
            );
            thread::yield_now();
        }
        assert!(
            panes.shared.lock().update.as_ref().is_none_or(|update| {
                !update
                    .screens
                    .iter()
                    .any(|(id, screen)| *id == pane && row(screen) == newer)
            }),
            "hidden pane must not publish new screen updates or wake the UI"
        );

        // A resize makes it stale. tmux reports the layout change, then the
        // new geometry, and perhaps the old geometry first: once two events
        // are taken, the layout change is.
        let seen = {
            let state = panes.shared.lock();
            state.queue_head_seq + state.queue.len() as u64
        };
        server
            .run(&["resize-window", "-t", TmuxServer::SESSION, "-x", "120"])
            .unwrap();
        wait("the resize is taken", &|state| {
            state.queue_head_seq >= seen + 2
        });

        // Revealed, and the client stops before it can capture the pane anew,
        // then exits.
        let client = panes.client.lock().unwrap().id().to_string();
        let stopped = std::process::Command::new("kill")
            .args(["-STOP", &client])
            .status()
            .unwrap();
        assert!(stopped.success());
        panes.set_visible(true);
        panes.client.lock().unwrap().kill().unwrap();
        let mut shown = older;
        let deadline = Instant::now() + Duration::from_secs(10);
        while !panes.is_finished() {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(woken.recv_timeout(left).is_ok(), "the panes never finished");
            for (id, screen) in panes.take_update().into_iter().flat_map(|u| u.screens) {
                if id == pane {
                    shown = row(&screen);
                }
            }
        }
        assert_eq!(shown, newer);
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

    /// Attaches a control-mode client to [`TmuxServer::SESSION`] and starts
    /// [`Panes`] with a wake channel.
    fn start_panes(server: &TmuxServer, initial: &layout::Change) -> (Panes, mpsc::Receiver<()>) {
        start_panes_in(server, initial, None)
    }

    /// As [`start_panes`], checked to be in the session with the ID `session`.
    fn start_panes_in(
        server: &TmuxServer,
        initial: &layout::Change,
        session: Option<u32>,
    ) -> (Panes, mpsc::Receiver<()>) {
        let client = server
            .control(&[
                "attach-session",
                "-E",
                "-f",
                "no-output,ignore-size,new-layouts",
                "-t",
                TmuxServer::SESSION,
            ])
            .unwrap();
        let (wake, woken) = mpsc::channel();
        let socket = server.socket().unwrap();
        let panes = Panes::start_checked(client, &socket, initial, session, 100, move || {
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
            op: InputOp::Encode(Input::Key(KeyPress {
                key: "enter".into(),
                shift: true,
                ..Default::default()
            })),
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
    fn prepare_paste_respects_barrier_without_charging_payload_to_reader_queue() {
        let pane = PaneId(1);
        let mut state = State::default();
        let output = Event::Output(pane, b"\x1b[?2004h".to_vec());
        state.queued += output.size();
        state.queue.push_back(output);
        let before = state.queued;
        let (reply_tx, _reply_rx) = mpsc::channel();
        state.push_urgent_input(InputRequest {
            pane,
            op: InputOp::PreparePaste {
                placed: false,
                has_newline: true,
            },
            reply: reply_tx,
            _reservation: None,
        });
        assert_eq!(state.urgent_inputs[0].barrier_seq, 1);
        assert_eq!(
            state.queued - before,
            std::mem::size_of::<InputRequest>(),
            "paste payload must never charge against QUEUE_LIMIT"
        );
    }
}
