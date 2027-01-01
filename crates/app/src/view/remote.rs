//! One remote terminal, with its Ghostty engine owned by a single worker.
//! The socket reader backpressures the host when the rendering worker falls behind.

use super::{Input, InputReservation, PaneId, PaneLayout, Rgba, Screen, backend::Backend};
use crate::panes::Update;
use agent_interface_roster::profiles::terminal::{Access, Close, Event, Stream, Writer};
use agent_interface_term::{
    Terminal,
    history::History,
    input::{Scroll, stream_paste},
};
use std::{
    io,
    ops::Range,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
    time::{Duration, Instant},
};

// Tests that let the repaint run out wait less: the time is not the claim.
const REPAINT_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 15 });
const CLOSE_GRACE: Duration = Duration::from_secs(1);
/// What Core begins a repaint with. A new engine needs no reset, and one would
/// erase the history written into it.
const RESET: &[u8] = b"\x1bc";

pub(crate) const PANE: PaneId = PaneId(0);
pub(crate) fn layout(size: (u16, u16)) -> PaneLayout {
    PaneLayout {
        id: PANE,
        left: 0,
        top: 0,
        cols: size.0,
        rows: size.1,
    }
}

enum Work {
    Wire(io::Result<Event>),
    Input(Input, mpsc::Sender<io::Result<Vec<u8>>>),
    PreparePaste {
        placed: bool,
        has_newline: bool,
        reply: mpsc::Sender<io::Result<bool>>,
    },
    Rows(Range<usize>, mpsc::Sender<io::Result<Screen>>),
    /// Sent as the view is shown or hidden, to a grid that may wait without a
    /// limit: the state says which. A full queue needs none, as the grid looks
    /// with each piece of work it takes.
    Wake,
    WriteFailed(io::Error),
}

enum WriteOp {
    Viewport,
    Input(Vec<u8>, mpsc::Sender<io::Result<()>>),
}

#[derive(Default)]
struct State {
    latest: Option<Update>,
    spare: Option<Screen>,
    ended: Option<String>,
    /// The rows above the screen at the end, for the terminal that goes on
    /// with the session.
    history: Option<History>,
    paused: bool,
    /// When a hidden view was last shown.
    shown: Option<Instant>,
    size: Option<(u16, u16)>,
    /// Whether `size` was asked for again: another client has sized the
    /// session since, so it is sent though it is what was sent last.
    size_again: bool,
}

/// Why a stream ended. After a lost connection, and at the profile's home after
/// an ended access, the pane opens it again by itself; an agent whose process
/// exited has to run again first.
pub(crate) const CONNECTION_LOST: &str = "Remote terminal connection lost";
pub(crate) const PROCESS_EXITED: &str = "Remote agent process exited";
pub(crate) const ACCESS_ENDED: &str = "Remote terminal access ended";

/// The error of input that never reached the connection.
fn not_sent() -> io::Error {
    io::Error::new(io::ErrorKind::NotConnected, NOT_SENT)
}

/// The error of input whose sending failed part way. It is never repeated.
fn sent_in_part() -> io::Error {
    io::Error::new(io::ErrorKind::NotConnected, SENT_IN_PART)
}

pub(crate) const NOT_SENT: &str = "The terminal was not ready, so this input was not sent.";
pub(crate) const SENT_IN_PART: &str =
    "The connection was lost while sending. A part of this input may have arrived.";

pub(crate) struct Remote {
    /// What the grant lets this terminal do: one to watch takes no input.
    access: Access,
    state: Arc<Mutex<State>>,
    work: SyncSender<Work>,
    writer: SyncSender<WriteOp>,
    close: Arc<Close>,
    /// What the last input was refused with, if it was.
    refused: Mutex<Option<String>>,
}

impl Remote {
    /// `older` brings the rows to put above the screen, if there are any. The
    /// worker takes up nothing of the stream before it has that answer, or
    /// its sender is gone.
    pub(crate) fn start(
        mut stream: Stream,
        writer: Writer,
        close: Close,
        older: Receiver<Option<History>>,
        wake: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        let state = Arc::new(Mutex::new(State::default()));
        let close = Arc::new(close);
        let (work, pending) = mpsc::sync_channel(32);
        let (writer_tx, writer_rx) = mpsc::sync_channel(1);
        let size = stream.size;
        let access = stream.access;
        let writer_state = Arc::clone(&state);
        let writer_work = work.clone();
        std::thread::Builder::new()
            .name("remote-terminal-write".into())
            .spawn(move || {
                run_writer(writer_rx, writer, &writer_state, &writer_work, size);
            })?;
        let worker_state = state.clone();
        let worker_close = close.clone();
        let worker_writer = writer_tx.clone();
        std::thread::Builder::new()
            .name("remote-terminal-grid".into())
            .spawn(move || {
                let older = older.recv().ok().flatten();
                // Outlives the stream, however that ends.
                let mut grid = None;
                let ended = Grid::new(size).and_then(|new| {
                    let grid = grid.insert(new);
                    grid.write_history(older);
                    run(pending, grid, size, access, &worker_state, &wake)
                });
                let reason = ended.unwrap_or_else(|error| {
                    match error.kind() {
                        // The transport went away, or stalled during a repaint
                        // or a write; the service may answer again.
                        io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::ConnectionAborted
                        | io::ErrorKind::BrokenPipe
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut => CONNECTION_LOST.to_owned(),
                        _ => error.to_string(),
                    }
                });
                worker_close.detach();
                // Read before the lock, which the interface thread takes too.
                let history = grid
                    .filter(|_| reason != PROCESS_EXITED)
                    .and_then(Grid::into_history);
                let mut state = worker_state.lock().unwrap();
                state.history = history;
                state.ended = Some(reason);
                drop(state);
                let _ = worker_writer.try_send(WriteOp::Viewport);
                wake();
            })?;
        let incoming = work.clone();
        std::thread::Builder::new()
            .name("remote-terminal-read".into())
            .spawn(move || {
                loop {
                    let frame = stream.read();
                    let ended = matches!(frame, Err(_) | Ok(Event::Ended(_)));
                    if incoming.send(Work::Wire(frame)).is_err() || ended {
                        break;
                    }
                }
            })?;
        Ok(Self {
            access,
            state,
            work,
            writer: writer_tx,
            close,
            refused: Mutex::default(),
        })
    }

    fn viewport(&self, paused: Option<bool>, size: Option<(u16, u16)>) -> io::Result<()> {
        let turned = {
            let mut state = self.state.lock().unwrap();
            if state.ended.is_some() {
                return Err(io::Error::other("Remote terminal closed"));
            }
            let turned = paused.is_some_and(|paused| paused != state.paused);
            if turned {
                state.paused = !state.paused;
                if !state.paused {
                    state.shown = Some(Instant::now());
                }
            }
            if size.is_some() {
                state.size_again |= state.size == size;
                state.size = size;
            }
            turned
        };
        if turned {
            let _ = self.work.try_send(Work::Wake);
        }
        // If full, the queued op will flush the latest viewport state before
        // and after running.
        match self.writer.try_send(WriteOp::Viewport) {
            Err(mpsc::TrySendError::Disconnected(_)) => {
                Err(io::Error::other("Remote terminal closed"))
            }
            _ => Ok(()),
        }
    }

    fn write_input(&self, bytes: &[u8]) -> io::Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        let (tx, rx) = mpsc::channel();
        self.writer
            .send(WriteOp::Input(bytes.to_vec(), tx))
            .map_err(|_| not_sent())?;
        // The writer drops what it never began to write.
        rx.recv().map_err(|_| not_sent())?
    }

    fn send_paste(&self, text: &str, placed: bool) -> io::Result<()> {
        let (tx, rx) = mpsc::channel();
        self.work
            .send(Work::PreparePaste {
                placed,
                has_newline: text.contains(['\r', '\n']),
                reply: tx,
            })
            .map_err(|_| not_sent())?;
        let bracketed = rx.recv().map_err(|_| not_sent())??;
        let mut begun = false;
        stream_paste(text, bracketed, |chunk| {
            let sent = self.write_input(chunk);
            if begun && sent.is_err() {
                return Err(sent_in_part());
            }
            begun = true;
            sent
        })
    }

    fn send_input(&self, input: Input) -> io::Result<()> {
        match input {
            Input::Paste(text) => self.send_paste(&text, false),
            Input::Place(text) => self.send_paste(&text, true),
            other => {
                let (tx, rx) = mpsc::channel();
                self.work
                    .send(Work::Input(other, tx))
                    .map_err(|_| not_sent())?;
                let bytes = rx.recv().map_err(|_| not_sent())??;
                if !bytes.is_empty() && self.access == Access::Type {
                    self.write_input(&bytes)?;
                }
                Ok(())
            }
        }
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.close.detach();
    }
}

fn publish(
    terminal: &mut Terminal,
    size: (u16, u16),
    access: Access,
    state: &Mutex<State>,
    wake: &dyn Fn(),
) -> io::Result<()> {
    let mut screen = state.lock().unwrap().spare.take().unwrap_or_default();
    terminal
        .read_screen(&mut screen)
        .map_err(io::Error::other)?;
    // A watcher's clicks reach no program, so a drag selects and the wheel
    // scrolls, even when the program tracks the mouse.
    if access == Access::Watch {
        screen.keep_mouse_local();
    }
    let mut shared = state.lock().unwrap();
    let old = shared.latest.replace(Update {
        layout: vec![layout(size)],
        screens: vec![(PANE, screen)],
    });
    let notify = old.is_none();
    if let Some(mut old) = old {
        shared.spare = old.screens.pop().map(|(_, screen)| screen);
    }
    drop(shared);
    if notify {
        wake();
    }
    Ok(())
}

/// Sole socket writer: flushes coalesced pause/resize state before and after
/// every input chunk so viewport updates never starve behind a large paste and
/// the grid worker never performs blocking socket I/O.
fn run_writer(
    ops: Receiver<WriteOp>,
    mut writer: Writer,
    state: &Mutex<State>,
    work: &SyncSender<Work>,
    initial_size: (u16, u16),
) {
    let mut sent_paused = false;
    let mut sent_size = Some(initial_size);
    let mut flush_viewport = |writer: &mut Writer| -> io::Result<bool> {
        loop {
            let (ended, hide, requested) = {
                let mut shared = state.lock().unwrap();
                if !shared.paused && std::mem::take(&mut shared.size_again) {
                    sent_size = None;
                }
                (shared.ended.is_some(), shared.paused, shared.size)
            };
            if ended {
                return Ok(false);
            }
            let need_pause = hide != sent_paused;
            let need_resize = !hide && requested.is_some() && sent_size != requested;
            if !need_pause && !need_resize {
                return Ok(true);
            }
            if need_pause {
                writer.pause(hide)?;
                sent_paused = hide;
            }
            if !sent_paused
                && let Some(wanted) = requested
                && sent_size != Some(wanted)
            {
                writer.resize(wanted.0, wanted.1)?;
                sent_size = Some(wanted);
            }
        }
    };
    while let Ok(op) = ops.recv() {
        match flush_viewport(&mut writer) {
            Ok(true) => {}
            Ok(false) => return,
            Err(error) => {
                let _ = work.send(Work::WriteFailed(error));
                return;
            }
        }
        if let WriteOp::Input(bytes, reply) = op {
            // A partial write cannot be retried without duplicating input.
            if let Err(error) = writer.input(&bytes) {
                // Before the answer, so that no later input reaches the worker
                // first and clears what was said of this one.
                let _ = work.send(Work::WriteFailed(error));
                let _ = reply.send(Err(sent_in_part()));
                return;
            }
            let _ = reply.send(Ok(()));
            match flush_viewport(&mut writer) {
                Ok(true) => {}
                Ok(false) => return,
                Err(error) => {
                    let _ = work.send(Work::WriteFailed(error));
                    return;
                }
            }
        }
    }
}

/// Whether the view is hidden. Shown since `counted`, it gets the repaint's
/// whole limit from then.
fn hidden(
    state: &Mutex<State>,
    counted: &mut Option<Instant>,
    repaint_deadline: &mut Instant,
) -> bool {
    let state = state.lock().unwrap();
    if let Some(shown) = state.shown
        && *counted != Some(shown)
    {
        *counted = Some(shown);
        *repaint_deadline = shown + REPAINT_TIMEOUT;
    }
    state.paused
}

/// The engine of a stream that is about to send its screen.
struct Grid {
    terminal: Terminal,
    /// The row to show once the repaint ends, if a person had scrolled up in
    /// the engine before this one.
    scrolled: Option<usize>,
}

impl Grid {
    fn new(size: (u16, u16)) -> io::Result<Self> {
        let terminal = Terminal::for_stream(size.0, size.1).map_err(io::Error::other)?;
        Ok(Self {
            terminal,
            scrolled: None,
        })
    }

    /// Puts `older` rows above the still empty screen. Rows that cannot be
    /// written are lost, but not the connection.
    fn write_history(&mut self, older: Option<History>) {
        self.scrolled = older.and_then(|older| self.terminal.write_history(&older).ok().flatten());
    }

    /// Gives the engine up for the rows above its screen, none if they cannot
    /// be read. A person whose repaint never ended is still where they were.
    fn into_history(mut self) -> Option<History> {
        if let Some(row) = self.scrolled {
            self.terminal.restore_scrolled_row(row);
        }
        self.terminal.into_history().ok()
    }
}

fn run(
    pending: Receiver<Work>,
    grid: &mut Grid,
    mut size: (u16, u16),
    access: Access,
    state: &Mutex<State>,
    wake: &dyn Fn(),
) -> io::Result<String> {
    let mut repaint = true;
    // The first bytes of a repaint, until they are known to be a reset or not.
    let mut start = Some(Vec::new());
    // Set when a repaint starts, with each piece of it, and by [`hidden`] once
    // its view is shown again. A healthy live or paused view may be silent
    // indefinitely.
    let mut repaint_deadline = Instant::now() + REPAINT_TIMEOUT;
    // The show the limit was last set from.
    let mut counted = None;
    // The key or paste that waits for the repaint to end, as the repainted
    // modes decide its bytes, and until when it does: it must not arrive long
    // after it was typed. The view sends the next one only once this one is
    // answered. Dropped unanswered, it was not sent.
    let mut held: Option<(Instant, Work)> = None;
    // Whether this repaint refused input: none after it is taken before the
    // repaint ends, or the program would get a part of what was typed.
    let mut refusing = false;
    let mut write_failure: Option<(Instant, io::Error)> = None;
    let mut dirty = false;
    let mut paused = false;
    let mut last = Instant::now();
    let interval = Duration::from_millis(16);
    loop {
        let now = Instant::now();
        if write_failure
            .as_ref()
            .is_some_and(|(until, _)| now >= *until)
        {
            return Err(write_failure.take().unwrap().1);
        }
        if repaint && now >= repaint_deadline {
            paused = hidden(state, &mut counted, &mut repaint_deadline);
            // Unless a show has just renewed it. A hidden view may wait for long.
            if !paused && now >= repaint_deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
        }
        if repaint && held.as_ref().is_some_and(|(until, _)| now >= *until) {
            // The repaint goes on, but what is typed behind this input must not
            // go out without it.
            held = None;
            refusing = true;
        }
        if dirty && !repaint && now >= last + interval {
            publish(&mut grid.terminal, size, access, state, wake)?;
            dirty = false;
            last = now;
        }
        let deadline = [
            (repaint && !paused).then_some(repaint_deadline),
            held.as_ref().map(|(until, _)| *until),
            write_failure.as_ref().map(|(until, _)| *until),
            (dirty && !repaint).then_some(last + interval),
        ]
        .into_iter()
        .flatten()
        .min();
        let ready = if repaint { None } else { held.take() };
        let work = if let Some((_, work)) = ready {
            work
        } else if let Some(until) = deadline {
            match pending.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(work) => work,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => break,
            }
        } else {
            let Ok(work) = pending.recv() else { break };
            work
        };
        paused = hidden(state, &mut counted, &mut repaint_deadline);
        match work {
            Work::Wire(Ok(Event::Output(mut bytes))) => {
                if let Some(mut begun) = start.take() {
                    begun.append(&mut bytes);
                    if begun.len() < RESET.len() && RESET.starts_with(&begun) {
                        start = Some(begun);
                    } else {
                        let rest = begun.strip_prefix(RESET).unwrap_or(&begun);
                        grid.terminal.write_stream(rest);
                    }
                } else {
                    grid.terminal.write_stream(&bytes);
                }
                if repaint {
                    repaint_deadline = Instant::now() + REPAINT_TIMEOUT;
                }
                dirty = true;
            }
            Work::Wire(Ok(Event::Resized(cols, rows))) => {
                grid.terminal.resize(cols, rows).map_err(io::Error::other)?;
                if cols != size.0 {
                    // The rows wrap elsewhere now.
                    grid.scrolled = None;
                }
                size = (cols, rows);
                dirty = true;
            }
            Work::Wire(Ok(Event::Dropped)) => {
                let mut replacement = Grid::new(size)?;
                replacement
                    .terminal
                    .invalidate_history_after(&grid.terminal);
                let lost = std::mem::replace(grid, replacement);
                grid.write_history(lost.into_history());
                start = Some(Vec::new());
                if !repaint {
                    repaint_deadline = Instant::now() + REPAINT_TIMEOUT;
                }
                repaint = true;
            }
            Work::Wire(Ok(Event::RepaintEnd)) => {
                if let Some(begun) = start.take() {
                    grid.terminal.write_stream(&begun);
                }
                if let Some(row) = grid.scrolled.take() {
                    grid.terminal.restore_scrolled_row(row);
                }
                repaint = false;
                refusing = false;
                dirty = true;
            }
            Work::Wire(end) => {
                if dirty && !repaint {
                    publish(&mut grid.terminal, size, access, state, wake)?;
                }
                return match end? {
                    Event::Ended(reason) => Ok(match reason.as_str() {
                        "process_exited" => PROCESS_EXITED,
                        "access_ended" => ACCESS_ENDED,
                        _ => CONNECTION_LOST,
                    }
                    .to_owned()),
                    _ => unreachable!(),
                };
            }
            Work::Rows(rows, reply) => {
                let mut screen = Screen::default();
                let result = grid
                    .terminal
                    .read_rows(rows, &mut screen)
                    .map(|()| screen)
                    .map_err(io::Error::other);
                let _ = reply.send(result);
            }
            Work::Input(input, reply) => {
                // A watcher's wheel scrolls its own view of the history.
                let input = match input {
                    Input::Wheel(_, rows) if access == Access::Watch => {
                        Input::Scroll(Scroll::Lines(rows))
                    }
                    input => input,
                };
                let result = if write_failure.is_some() {
                    Err(not_sent())
                } else if access == Access::Watch && matches!(input, Input::Mouse(..)) {
                    // It selects in the view instead.
                    Ok(Vec::new())
                } else if access == Access::Watch && !matches!(input, Input::Scroll(_)) {
                    Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "Watch-only terminal",
                    ))
                } else if repaint && !matches!(input, Input::Key(_)) {
                    // A scroll or a click, dropped: the rest of the repaint
                    // would leave the view in history, or the click on a
                    // screen the person had not seen.
                    Err(not_sent())
                } else if repaint {
                    if !refusing {
                        let until = Instant::now() + REPAINT_TIMEOUT;
                        held = Some((until, Work::Input(input, reply)));
                    }
                    continue;
                } else {
                    // Key and scroll inputs update the viewport before encoding; mark
                    // dirty on entry so even an encoder error cannot strand the
                    // published viewport in scrollback history.
                    dirty = true;
                    grid.terminal.encode_input(&input).map_err(io::Error::other)
                };
                let _ = reply.send(result);
            }
            Work::PreparePaste {
                placed,
                has_newline,
                reply,
            } => {
                let result = if write_failure.is_some() {
                    Err(not_sent())
                } else if access == Access::Watch {
                    Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "Watch-only terminal",
                    ))
                } else if repaint {
                    if !refusing {
                        let until = Instant::now() + REPAINT_TIMEOUT;
                        let paste = Work::PreparePaste {
                            placed,
                            has_newline,
                            reply,
                        };
                        held = Some((until, paste));
                    }
                    continue;
                } else if let Some(why) =
                    crate::panes::paste_refused(placed, has_newline, &grid.terminal)
                {
                    Err(io::Error::other(why))
                } else {
                    dirty = true;
                    grid.terminal
                        .prepare_paste(placed, has_newline)
                        .map_err(io::Error::other)
                };
                let _ = reply.send(result);
            }
            Work::Wake => {}
            Work::WriteFailed(error) => {
                write_failure.get_or_insert_with(|| (Instant::now() + CLOSE_GRACE, error));
            }
        }
    }
    Ok("Remote terminal detached".into())
}

impl Backend for Remote {
    fn read_only(&self) -> bool {
        self.access == Access::Watch
    }
    fn set_visible(&self, visible: bool) {
        let _ = self.viewport(Some(!visible), None);
    }
    fn take_update(&self) -> Option<Update> {
        self.state.lock().unwrap().latest.take()
    }
    fn recycle(&self, mut screens: Vec<Screen>) {
        if let Some(screen) = screens.pop() {
            self.state.lock().unwrap().spare = Some(screen);
        }
    }
    fn send_reserved_input(
        &self,
        _: PaneId,
        input: Input,
        _reservation: Option<Arc<InputReservation>>,
    ) -> io::Result<()> {
        let typed = matches!(input, Input::Key(_) | Input::Paste(_) | Input::Place(_));
        let result = self.send_input(input);
        let mut refused = self.refused.lock().unwrap();
        match result {
            // A dropped scroll or click says nothing itself, and leaves what
            // was said of the typed input before it. So does any input after
            // one that may have arrived in part, or that one would seem unsent.
            Err(error)
                if error.kind() == io::ErrorKind::NotConnected
                    && (!typed || refused.as_deref() == Some(SENT_IN_PART)) =>
            {
                match &*refused {
                    Some(said) => Err(io::Error::other(said.clone())),
                    None => Ok(()),
                }
            }
            result => {
                *refused = result.as_ref().err().map(ToString::to_string);
                result
            }
        }
    }
    fn read_rows(&self, _: PaneId, rows: Range<usize>) -> io::Result<Screen> {
        let (tx, rx) = mpsc::channel();
        self.work
            .send(Work::Rows(rows, tx))
            .map_err(|_| io::Error::other("Remote terminal closed"))?;
        rx.recv()
            .map_err(|_| io::Error::other("Remote terminal closed"))?
    }
    fn set_size(&self, cols: u16, rows: u16) -> io::Result<()> {
        if !agent_interface_roster::profiles::terminal::valid_dimensions(cols, rows) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Unsupported terminal dimensions",
            ));
        }
        self.viewport(None, Some((cols, rows)))
    }
    fn ignore_size(&self) -> io::Result<()> {
        Ok(())
    }
    fn set_colors(&self, _: Rgba, _: Rgba) {}
    fn failure(&self) -> Option<String> {
        self.state.lock().unwrap().ended.clone()
    }
    fn is_finished(&self) -> bool {
        self.state.lock().unwrap().ended.is_some()
    }
    fn take_history(&self) -> Option<History> {
        self.state.lock().unwrap().history.take()
    }
    fn take_windows_changed(&self) -> bool {
        false
    }
    fn shutdown(&self) {
        self.close.detach();
    }
}

#[cfg(all(test, not(feature = "skip-shell-tests")))]
mod tests;
