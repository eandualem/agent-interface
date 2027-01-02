//! The terminal grid: draws the panes' owned display data with GPUI
//! (`ARCHITECTURE.md`).
//!
//! Terminal columns come from the display data, never from text layout.
//! Ligatures are off. With a monospaced font, each run of plain ASCII text
//! with one style is shaped as one line, with every character's advance
//! forced to one cell, and placed at its first column; every other
//! character, and every character of a proportional font, is shaped on its
//! own and placed at its own column.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use agent_interface_term::{
    Attributes, Color, Screen, Style, Underline, Width,
    input::{Button, Input, KeyPress, MouseAction, Pointer, Scroll},
};
use agent_interface_tmux::control::PaneId;
use futures::StreamExt;
use futures::channel::{mpsc::UnboundedReceiver, oneshot};
use gpui::{
    App, Bounds, Context, FocusHandle, Font, FontFeatures, FontStyle, FontWeight, Hsla,
    IntoElement, KeyDownEvent, Keystroke, Pixels, Render, Rgba, SharedString, Size,
    StrikethroughStyle, TextAlign, TextRun, TextSystem, UnderlineStyle, Window, canvas, div, fill,
    point, prelude::*, px, size,
};

use crate::desktop::reads::{contrast, luminance, step_that_reads};
use crate::panes::{PaneLayout, Panes, Update};

mod accessibility;
mod address;
pub(crate) mod backend;
#[cfg(all(test, not(feature = "skip-shell-tests")))]
mod perf_r2;
pub(crate) mod remote;
use address::Address;
use backend::Backend;
mod clipboard;
pub(crate) mod files;
pub(crate) mod find;
mod readable;
mod scroll;
mod selection;
use scroll::WheelGesture;
use selection::Selection;

/// The font and colours of the terminal grid.
#[derive(Clone, Debug, PartialEq)]
pub struct Appearance {
    /// The font family, such as `Menlo`.
    pub font_family: SharedString,
    /// The font size, in points.
    pub font_size: f32,
    /// The default text colour.
    pub foreground: Rgba,
    /// The default background colour.
    pub background: Rgba,
    /// The cursor's colour.
    pub cursor: Rgba,
    /// Selected text's background.
    pub selection: Rgba,
    /// Selected text's colour.
    pub selection_text: Rgba,
    /// The first sixteen palette colours. The rest of the 256-colour palette
    /// is the standard colour cube and grey ramp.
    pub palette: [Rgba; 16],
}

impl Appearance {
    /// The ground and the words of a message over the grid: the terminal's
    /// own red, and words that read on it, so a message shows in any theme.
    fn alert(&self) -> (Rgba, Rgba) {
        let red = self.palette[1];
        (red, alert_words(red, self.background, self.foreground))
    }

    /// The same of a message that is no error: the terminal's own text and
    /// ground, with enough of the one laid over the other to stand apart.
    fn notice(&self) -> (Rgba, Rgba) {
        let (text, ground) = (self.foreground, self.background);
        let washed = |ground: f32, text: f32| ground + (text - ground) * NOTICE_WASH;
        let ground = Rgba {
            r: washed(ground.r, text.r),
            g: washed(ground.g, text.g),
            b: washed(ground.b, text.b),
            a: 1.0,
        };
        (ground, text)
    }
}

/// Whichever of the terminal's `ground` and `text` reads better on its `red`. Where
/// neither has 4.5:1 it goes on from the red, toward black or white, just as far
/// as it needs, or to the end where that is not enough. It stays on its side:
/// beyond a middling red, words can have more contrast and yet read worse.
pub(crate) fn alert_words(red: Rgba, ground: Rgba, text: Rgba) -> Rgba {
    let reads = |colour| contrast(colour, red);
    let words = if reads(ground) >= reads(text) {
        ground
    } else {
        text
    };
    let end = if luminance(words) < luminance(red) {
        gpui::rgb(0x000000)
    } else {
        gpui::rgb(0xffffff)
    };
    step_that_reads(words, end, &[(red, 4.5)])
}

/// How much of the terminal's text colour the ground of a notice over it has.
const NOTICE_WASH: f32 = 0.12;

/// The size of one terminal cell, in pixels.
pub fn cell_size(text_system: &TextSystem, appearance: &Appearance) -> Size<Pixels> {
    let font = terminal_font(text_system, &appearance.font_family);
    let font_id = text_system.resolve_font(&font);
    let font_size = px(appearance.font_size);
    let width = text_system
        .advance(font_id, font_size, 'M')
        .map(|advance| advance.width)
        .unwrap_or(font_size * 0.6);
    // Font metrics give the descent as a negative distance below the baseline.
    let ascent = f32::from(text_system.ascent(font_id, font_size));
    let descent = f32::from(text_system.descent(font_id, font_size)).abs();
    size(width, px((ascent + descent).ceil()))
}

/// The whole cells of `cell`'s size that fit in `area`.
fn cells_in(area: Size<Pixels>, cell: Size<Pixels>) -> (u16, u16) {
    let count = |length: Pixels, cell: Pixels| {
        (f32::from(length) / f32::from(cell))
            .floor()
            .clamp(1.0, f32::from(u16::MAX)) as u16
    };
    (
        count(area.width, cell.width),
        count(area.height, cell.height),
    )
}

/// The size an embedded view as large as `area` declares to its session.
pub(crate) fn embedded_cells(
    area: Size<Pixels>,
    text_system: &TextSystem,
    appearance: &Appearance,
) -> (u16, u16) {
    let grid = size(area.width - px(2.0 * SIDE_INSET), area.height);
    cells_in(grid, cell_size(text_system, appearance))
}

/// Returns the font for terminal text: `family`, or the font that stands in
/// for it ([`monospace_family`]), with ligatures and other contextual
/// substitutions off, so that each character keeps its own cell.
pub(crate) fn terminal_font(text_system: &TextSystem, family: &SharedString) -> Font {
    let mut font = gpui::font(monospace_family(text_system, family));
    font.features = FontFeatures(Arc::new(
        ["calt", "liga", "dlig", "clig"]
            .into_iter()
            .map(|tag| (tag.to_owned(), 0))
            .collect(),
    ));
    font
}

/// Monospaced families tried, in order, when the chosen one can't be used and
/// the system names none that can.
/// The space kept clear inside a terminal's left and right edges. The grid
/// is laid out inside it, so its columns, painting and pointer all start
/// past it and no text reaches the card's border.
const SIDE_INSET: f32 = 6.0;

pub(crate) const MONOSPACE_FAMILIES: [&str; 6] = [
    "Menlo",
    "DejaVu Sans Mono",
    "Noto Sans Mono",
    "Liberation Mono",
    "Ubuntu Mono",
    "JetBrains Mono",
];

/// `family` when it is installed and monospaced; otherwise the system's
/// monospace font (fontconfig's `monospace`, on Linux), then the first of
/// [`MONOSPACE_FAMILIES`] installed. GPUI draws a family it can't load in a
/// proportional interface font, and a grid sized by that font's `M` leaves a
/// gap after every narrower letter. Each family's answer is kept.
pub(crate) fn monospace_family(text_system: &TextSystem, family: &SharedString) -> SharedString {
    static CHOSEN: std::sync::Mutex<Vec<(SharedString, SharedString)>> =
        std::sync::Mutex::new(Vec::new());
    let mut chosen = CHOSEN
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((_, usable)) = chosen.iter().find(|(asked, _)| asked == family) {
        return usable.clone();
    }
    let usable = std::iter::once(family.clone())
        // Asked only when the family itself won't do.
        .chain(
            std::iter::once_with(system_monospace)
                .flatten()
                .map(SharedString::from),
        )
        .chain(MONOSPACE_FAMILIES.map(SharedString::from))
        .find(|candidate| {
            let id = text_system.resolve_font(&gpui::font(candidate.clone()));
            // A family that didn't load resolves to a fallback of another name.
            text_system
                .get_font_for_id(id)
                .is_some_and(|font| font.family == *candidate)
                // Rounding in a font's metrics doesn't replace it.
                && advances_alike(text_system, id, px(13.0), 0.01)
        })
        .unwrap_or_else(|| family.clone());
    if usable != *family {
        tracing::warn!(
            "terminal font {family} is not an installed monospaced font; using {usable}"
        );
    }
    chosen.push((family.clone(), usable.clone()));
    usable
}

/// The family fontconfig gives for `monospace`, such as the one a desktop's
/// font settings chose.
fn system_monospace() -> Option<String> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let output = std::process::Command::new("fc-match")
        .args(["-f", "%{family[0]}", "monospace"])
        .output()
        .ok()?;
    let family = String::from_utf8(output.stdout).ok()?.trim().to_owned();
    (output.status.success() && !family.is_empty()).then_some(family)
}

/// Returns whether every printable ASCII character of the font advances as
/// far as `M`, so a run of them can be shaped as one line.
fn is_monospaced(text_system: &TextSystem, appearance: &Appearance) -> bool {
    let font = terminal_font(text_system, &appearance.font_family);
    advances_alike(
        text_system,
        text_system.resolve_font(&font),
        px(appearance.font_size),
        // Batched runs need cells exactly alike, or they drift.
        0.0,
    )
}

fn advances_alike(
    text_system: &TextSystem,
    font_id: gpui::FontId,
    size: Pixels,
    tolerance: f32,
) -> bool {
    let advance = |ch| text_system.advance(font_id, size, ch).map(|a| a.width).ok();
    let Some(cell) = advance('M') else {
        return false;
    };
    (b' '..=b'~').all(|byte| {
        advance(char::from(byte)).is_some_and(|width| (width - cell).abs() <= px(tolerance))
    })
}

/// A view that draws the panes of one tmux window and sends typed keys to one
/// of them.
pub struct TerminalView {
    panes: Option<Arc<dyn Backend>>,
    grid: Rc<RefCell<Grid>>,
    // Input goes to this exact pane after explicit clicking or navigation.
    input: Option<PaneId>,
    initial_input: PaneId,
    focus: FocusHandle,
    failure_reported: bool,
    embedded: bool,
    input_queue: InputQueue,
    file_route: Option<files::Destination>,
    transferring: bool,
    /// What went wrong with the input the session answered last.
    input_error: Option<String>,
    /// Whether the terminal was clicked since that answer, or it refused a paste
    /// or a note and another came: it is no longer said.
    answer_dismissed: bool,
    /// How many of the inputs on their way came before the last paste or note.
    before_last_paste: usize,
    /// What is said of typed input that was not sent, or only in part, until the
    /// terminal is clicked, whatever else is said meanwhile.
    typed_lost: Option<&'static str>,
    input_rejection: Option<String>,
    /// Why the last note or files were not given to the session at all, until the
    /// terminal is clicked or typed into, or another paste or note is given.
    not_given: Option<&'static str>,
    /// Whether what was typed last was refused: here, by its full queue or for
    /// want of a pane to type into, by the session, or in the lost view of the
    /// same session.
    refused_typing: bool,
    /// Whether an ended session's message is left unpainted, while its
    /// agent restarts into a new one.
    quiet_end: bool,
    closed_reported: bool,
    settled_reported: bool,
    first_screen_reported: bool,
    wheel: Option<(PaneId, f32)>,
    program_press: Option<(PaneId, Button, Pointer)>,
    /// The address that was pressed, and where it was drawn: letting go there
    /// opens it.
    pressed_address: Option<(String, Vec<Bounds<Pixels>>)>,
    pointer_subscriptions: Vec<gpui::Subscription>,
    wheel_gesture: WheelGesture,
    /// The last click, while it can still be the first half of a double click.
    click: Option<gpui::Task<()>>,
    /// Where a selection is being dragged, and whether the pane is scrolling
    /// because the drag is past its top or bottom.
    drag: Option<gpui::Point<Pixels>>,
    autoscrolling: bool,
    /// Whether `hide` has told the backend this view is hidden since it was
    /// created or last shown.
    hidden: std::cell::Cell<bool>,
}

pub(crate) struct Disconnected(pub Option<String>);

/// How long after a click a second one still makes it a double click.
const DOUBLE_CLICK: std::time::Duration = std::time::Duration::from_millis(500);

/// Whether `key` is Copy in a terminal. Linux also takes the CUA keys, which
/// Omarchy's universal Super+C and Super+V send to every window.
pub(crate) fn copies(key: &gpui::Keystroke) -> bool {
    let mods = key.modifiers;
    let linux = !cfg!(target_os = "macos") && mods.control && !mods.alt;
    (mods.platform && !mods.control && !mods.alt && key.key == "c")
        || (linux && mods.shift && key.key == "c")
        || (linux && !mods.shift && !mods.platform && key.key == "insert")
}

/// Apply a published pane update to `grid`. Screen-cache pruning and selection
/// clearing run only when `update.layout` differs from `grid.layout`; every
/// incoming screen still validates selection bounds and recycles its displaced
/// buffer.
fn apply_screen_update(grid: &mut Grid, update: Update) -> Vec<Screen> {
    grid.text_rows = None;
    // Another session numbers its history anew, so a selection in the last
    // one's would be on other rows of this.
    if std::mem::take(&mut grid.last_screen) {
        grid.selection = None;
    }
    if grid.layout != update.layout {
        grid.selection = None;
        let size = grid.session_size();
        grid.layout = update.layout;
        if grid.session_size() != size {
            grid.asked_back = None;
        }
        if grid.layout.len() <= 8 {
            grid.screens
                .retain(|id, _| grid.layout.iter().any(|pane| pane.id == *id));
        } else {
            let visible: std::collections::HashSet<PaneId> =
                grid.layout.iter().map(|pane| pane.id).collect();
            grid.screens.retain(|id, _| visible.contains(id));
        }
        grid.paint_cache.retain_panes(&grid.screens);
        grid.a11y_cache.retain_panes(&grid.screens);
    }
    update
        .screens
        .into_iter()
        .filter_map(|(pane, screen)| {
            if grid
                .selection
                .as_ref()
                .is_some_and(|selection| selection.pane == pane && !selection.valid_for(&screen))
            {
                grid.selection = None;
            }
            grid.screens.insert(pane, screen)
        })
        .collect()
}
/// Outcome of handling one backend wake in an embedded `TerminalView`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WakeOutcome {
    /// Whether GPUI should be notified to repaint.
    notify: bool,
    /// Whether `Disconnected` should be emitted right now.
    emit_disconnected: bool,
    /// Whether the backend has finished and the wake loop may exit.
    finished: bool,
}

/// Process one backend wake for an embedded terminal view without needing a
/// draw or a polling timer:
/// - While healthy and hidden, skip GPUI repaints completely.
/// - Once the backend has closed/ended, drain any waiting pre-hide slot (so
///   local workers publish their final dirty frame and remote backends hand
///   over their last frame) before signalling `Disconnected` exactly once.
fn handle_embedded_wake(
    panes: &dyn Backend,
    grid: &mut Grid,
    hidden: bool,
    closed_reported: &mut bool,
) -> WakeOutcome {
    if panes.closed() {
        if let Some(update) = panes.take_update() {
            let replaced = apply_screen_update(grid, update);
            panes.recycle(replaced);
        }
        let finished = panes.is_finished();
        let emit_disconnected = if finished && !*closed_reported {
            *closed_reported = true;
            true
        } else {
            false
        };
        WakeOutcome {
            notify: finished || !hidden,
            emit_disconnected,
            finished,
        }
    } else {
        WakeOutcome {
            notify: !hidden,
            emit_disconnected: false,
            finished: false,
        }
    }
}

impl gpui::EventEmitter<Disconnected> for TerminalView {}

pub(crate) struct Focus;
impl gpui::EventEmitter<Focus> for TerminalView {}

/// An embedded view's first screen has arrived, so it can take the keys.
pub(crate) struct FirstScreen;
impl gpui::EventEmitter<FirstScreen> for TerminalView {}

/// An embedded view's session has ended, and it says what became of all that
/// was typed into it: another view can take its place. Follows [`Disconnected`].
pub(crate) struct Settled;
impl gpui::EventEmitter<Settled> for TerminalView {}

/// Frame-level parameters that invalidate cached per-row shaped lines and
/// background runs when changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PaintConfig {
    appearance_gen: u64,
    font_size_bits: u32,
    cell_width_bits: u32,
    batch_ascii: bool,
}

/// Cache key for a single terminal row's background runs and shaped text runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PaintRowKey {
    row_gen: u64,
    cursor_col: Option<u16>,
    selected_start: u16,
    selected_end: u16,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct BgRun {
    start_col: u16,
    len: u16,
    color: Hsla,
}

struct ShapedRun {
    col: u16,
    line: gpui::ShapedLine,
}

struct CachedPaintRow {
    key: PaintRowKey,
    bg_runs: Vec<BgRun>,
    text_runs: Vec<ShapedRun>,
}

#[derive(Default)]
struct GridPaintCache {
    config: Option<PaintConfig>,
    panes: HashMap<PaneId, Vec<Option<CachedPaintRow>>>,
    #[cfg(test)]
    hits: usize,
    #[cfg(test)]
    misses: usize,
}

impl GridPaintCache {
    fn clear(&mut self) {
        self.panes.clear();
        self.config = None;
    }

    fn retain_panes(&mut self, screens: &HashMap<PaneId, Screen>) {
        self.panes.retain(|id, _| screens.contains_key(id));
    }
}

/// What the grid draws, shared with the paint callback of each frame.
struct Grid {
    layout: Vec<PaneLayout>,
    screens: HashMap<PaneId, Screen>,
    /// Whether these are still those of the view this one took the place of;
    /// see [`TerminalView::keep_last_screen`].
    last_screen: bool,
    appearance: Appearance,
    appearance_gen: u64,
    cell: Size<Pixels>,
    /// Whether runs of ASCII text may be shaped together: only with a
    /// monospaced font, so that no character moves off its column.
    batch_ascii: bool,
    /// The terminal font, built once: building it allocates.
    font: Font,
    bounds: Option<Bounds<Pixels>>,
    original_cell: Size<Pixels>,
    original_font_size: f32,
    selection: Option<Selection>,
    /// The size last declared to tmux for an embedded view, in cells.
    requested: Option<(u16, u16)>,
    contributes_size: bool,
    /// When [`TerminalView::take_size_back`] last asked for the size the
    /// session has now to change.
    asked_back: Option<std::time::Instant>,
    /// While set, an embedded view keeps the size it last declared and scales
    /// to its bounds instead: its pane is moving, not resizing.
    hold_size: bool,
    /// Whether its session has ended: nothing answers a new size any more.
    ended: bool,
    /// Room kept clear at the foot: the screen is drawn whole rows higher
    /// while its last line of text would end within it.
    clear_foot: Pixels,
    /// How many rows down the panes' text reaches, 0 with none, counted only
    /// while [`Grid::lift`] needs it, once after the screens change.
    text_rows: Option<f32>,
    /// How far the screen was drawn up when last painted: a selection does
    /// not reach the rows clipped above the view.
    lifted: Pixels,
    /// The address drawn underlined, which a click would open.
    pointed: Option<(PaneId, Address)>,
    /// Where that was drawn, a part for each of its rows.
    underlined: Vec<Bounds<Pixels>>,
    /// Where the notice or the card drawn over the foot begins.
    covered_from: Option<Pixels>,
    /// Where a header that shows while the pointer is in the pane ends.
    header_foot: Option<Pixels>,
    /// Where the tag lies that the pane shows over the terminal, such as Restart pending.
    tag: Option<Bounds<Pixels>>,
    paint_cache: GridPaintCache,
    a11y_cache: accessibility::A11yCache,
}

impl TerminalView {
    /// Creates a view of the panes in `layout`, which `panes` keeps up to
    /// date. Typed keys go to `input`. `woken` receives a message whenever
    /// `panes` has an update.
    pub fn new(
        panes: Arc<Panes>,
        layout: Vec<PaneLayout>,
        input: PaneId,
        appearance: Appearance,
        woken: UnboundedReceiver<()>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let view = Self::create(panes, layout, input, appearance, woken, false, cx);
        window.focus(&view.focus, cx);
        view
    }

    /// A terminal inside a workspace. It takes focus only on a click and a
    /// detached session does not close the application.
    pub(crate) fn embedded(
        panes: Arc<dyn Backend>,
        layout: Vec<PaneLayout>,
        input: PaneId,
        appearance: Appearance,
        woken: UnboundedReceiver<()>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::create(panes, layout, input, appearance, woken, true, cx)
    }

    #[allow(clippy::too_many_arguments)]
    fn create(
        panes: Arc<dyn Backend>,
        layout: Vec<PaneLayout>,
        input: PaneId,
        appearance: Appearance,
        mut woken: UnboundedReceiver<()>,
        embedded: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        cx.on_release(|view, cx| {
            view.release_mouse();
            let drained = view.input_queue.close();
            let panes = view.panes.take();
            cx.background_executor()
                .spawn(async move {
                    if let Some(panes) = panes {
                        if let Some(drained) = drained {
                            let _ = drained.recv_timeout(std::time::Duration::from_secs(1));
                        }
                        panes.shutdown();
                    }
                })
                .detach();
        })
        .detach();
        let (status, mut statuses) = futures::channel::mpsc::unbounded();
        let input_queue = input_queue(Arc::clone(&panes), move |error| {
            let _ = status.unbounded_send(error);
        });
        cx.spawn(async move |this, cx| {
            while let Some(error) = statuses.next().await {
                if this
                    .update(cx, |view, cx| view.take_answer(error, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        // An update is taken when the next frame is drawn, so the worker
        // copies at most one update per frame. While hidden and healthy, skip
        // GPUI repaints; on EOF/end, drain any waiting slot so the worker
        // publishes its final frame and signals disconnection without timers.
        cx.spawn(async move |this, cx| {
            while woken.next().await.is_some() {
                let finished = this.update(cx, |view, cx| {
                    if view.embedded {
                        if !view.first_screen_reported {
                            view.take_update();
                            if view.has_own_screen() {
                                view.first_screen_reported = true;
                                cx.emit(FirstScreen);
                            }
                        }
                        let panes =
                            Arc::clone(view.panes.as_ref().expect("terminal entity is alive"));
                        let outcome = handle_embedded_wake(
                            panes.as_ref(),
                            &mut view.grid.borrow_mut(),
                            view.hidden.get(),
                            &mut view.closed_reported,
                        );
                        if outcome.finished {
                            view.report_failure();
                        }
                        if outcome.emit_disconnected {
                            cx.emit(Disconnected(panes.failure()));
                            view.report_settled(cx);
                        }
                        if outcome.notify {
                            cx.notify();
                        }
                        outcome.finished
                    } else {
                        let finished = view.panes().is_finished();
                        if finished {
                            view.report_failure();
                            cx.quit();
                        }
                        cx.notify();
                        finished
                    }
                });
                if finished.unwrap_or(true) {
                    break;
                }
            }
        })
        .detach();
        let cell = cell_size(cx.text_system(), &appearance);
        let batch_ascii = is_monospaced(cx.text_system(), &appearance);
        let font = terminal_font(cx.text_system(), &appearance.font_family);
        panes.set_colors(appearance.foreground, appearance.background);
        Self {
            panes: Some(panes),
            grid: Rc::new(RefCell::new(Grid {
                layout,
                screens: HashMap::new(),
                last_screen: false,
                original_font_size: appearance.font_size,
                appearance,
                appearance_gen: 1,
                cell,
                original_cell: cell,
                bounds: None,
                batch_ascii,
                font,
                selection: None,
                requested: None,
                contributes_size: false,
                asked_back: None,
                hold_size: false,
                ended: false,
                clear_foot: px(0.),
                text_rows: None,
                lifted: px(0.),
                pointed: None,
                underlined: Vec::new(),
                covered_from: None,
                header_foot: None,
                tag: None,
                paint_cache: GridPaintCache::default(),
                a11y_cache: accessibility::A11yCache::default(),
            })),
            input: (!embedded).then_some(input),
            initial_input: input,
            focus,
            failure_reported: false,
            embedded,
            input_queue,
            input_error: None,
            answer_dismissed: false,
            before_last_paste: 0,
            typed_lost: None,
            input_rejection: None,
            not_given: None,
            refused_typing: false,
            file_route: None,
            transferring: false,
            quiet_end: false,
            closed_reported: false,
            settled_reported: false,
            first_screen_reported: false,
            wheel: None,
            program_press: None,
            pressed_address: None,
            pointer_subscriptions: Vec::new(),
            wheel_gesture: WheelGesture::default(),
            click: None,
            drag: None,
            autoscrolling: false,
            hidden: std::cell::Cell::new(false),
        }
    }

    /// Whether its session has ended, even before its last output is drawn.
    pub(crate) fn ended(&self) -> bool {
        self.panes().closed()
    }

    /// Leave an ended session's message unpainted while `quiet`.
    pub(crate) fn quiet_end(&mut self, quiet: bool, cx: &mut Context<Self>) {
        if self.quiet_end != quiet {
            self.quiet_end = quiet;
            cx.notify();
        }
    }

    /// The message painted over the terminal, if any. That files are on their
    /// way is said only while nothing went wrong.
    pub(crate) fn message(&self) -> Option<String> {
        painted(
            self.rejection().as_deref(),
            self.said_error(),
            self.quiet_end,
            || self.panes().is_finished(),
            || self.panes().closed(),
            || self.panes().failure(),
        )
        .or_else(|| self.transferring.then(|| SENDING_FILES.into()))
    }

    /// What the session answered last went wrong, until the terminal is clicked.
    fn said_error(&self) -> Option<&str> {
        let error = self.input_error.as_deref();
        error.filter(|_| !self.answer_dismissed)
    }

    /// What stays until the terminal is clicked, typed input that was lost first.
    fn rejection(&self) -> Option<String> {
        let said = [
            self.typed_lost,
            self.not_given,
            self.input_rejection.as_deref(),
        ];
        let said = said.into_iter().flatten().collect::<Vec<_>>().join(" ");
        if self.typed_lost.is_some() {
            return Some(until_clicked(&said));
        }
        (!said.is_empty()).then_some(said)
    }

    /// The same notice at the foot of the terminal or above a stopped agent's card.
    pub(crate) fn message_line(&self) -> Option<gpui::Div> {
        let message = self.message()?;
        let appearance = &self.grid.borrow().appearance;
        let (ground, words) = if message == SENDING_FILES {
            appearance.notice()
        } else {
            appearance.alert()
        };
        Some(
            div()
                .when(self.embedded, |el| el.px(px(SIDE_INSET)))
                .bg(ground)
                .text_color(words)
                .text_sm()
                .child(
                    div()
                        .debug_selector(|| "terminal-message-words".into())
                        .child(message),
                ),
        )
    }

    /// Take the place of the `lost` view of the same pane: the keys stay in it,
    /// and it goes on saying what the lost one said of input that was not
    /// sent, or only in part, and that files were not pasted, also of those
    /// still on their way, until the terminal is clicked.
    pub(crate) fn replace(&mut self, lost: &Self) {
        self.focus = lost.focus.clone();
        let files = lost.transferring.then_some(NOT_PASTED);
        self.say_undelivered(lost.unsent(), files.or_else(|| lost.unpasted()));
    }

    /// Say what did not reach the program, `typed` input or `files` or both,
    /// until the terminal is clicked.
    fn say_undelivered(&mut self, typed: Option<&'static str>, files: Option<&str>) {
        self.typed_lost = typed;
        self.input_rejection = files.map(until_clicked);
    }

    /// Say that typed input was not sent, beside what is said of files.
    fn refuse_typed(&mut self, cx: &mut Context<Self>) {
        let typed = self.unsent().unwrap_or(remote::NOT_SENT);
        self.say_undelivered(Some(typed), self.unpasted());
        cx.notify();
    }

    /// Show the screen of the `lost` view, at its size, until this session has
    /// sent its own, as a remote one does some time after it opens. What is
    /// typed meanwhile waits in the backend for that screen, or is refused if
    /// what was typed last did not arrive. Only a lone pane of the same ID:
    /// another's screen would take the keys of this one's.
    pub(crate) fn keep_last_screen(&mut self, lost: &Self) {
        self.refused_typing = lost.leaves_a_gap();
        let lost = lost.grid.borrow();
        if let [pane] = lost.layout.as_slice()
            && pane.id == self.initial_input
            && let Some(screen) = lost.screens.get(&pane.id)
        {
            let mut grid = self.grid.borrow_mut();
            grid.screens.insert(pane.id, screen.clone());
            grid.layout = lost.layout.clone();
            grid.last_screen = true;
        }
    }

    /// The size of its session in cells, as its panes cover it. It can differ
    /// from the size this view declared, where another client decides it.
    pub(crate) fn session_size(&self) -> (u16, u16) {
        let grid = self.grid.borrow();
        grid.layout.iter().fold((0, 0), |(cols, rows), pane| {
            (
                cols.max(pane.left.saturating_add(pane.cols)),
                rows.max(pane.top.saturating_add(pane.rows)),
            )
        })
    }

    /// The rows above its screen once its session has ended, for the next view
    /// of the same session. Given out once.
    pub(crate) fn take_history(&self) -> Option<agent_interface_term::history::History> {
        self.panes().take_history()
    }

    /// Whether what was typed last did not arrive, so that the program would
    /// get what is typed next without it, also once a click has dismissed that.
    fn leaves_a_gap(&self) -> bool {
        self.refused_typing || unsent_in(self.input_error.as_deref()).is_some()
    }

    /// Whether it still shows the lost view's screen.
    pub(crate) fn shows_last_screen(&self) -> bool {
        self.grid.borrow().last_screen
    }

    /// Whether it holds a screen: its session's own or the lost view's.
    pub(crate) fn has_screen(&self) -> bool {
        !self.grid.borrow().screens.is_empty()
    }

    /// Whether its session has sent a screen.
    fn has_own_screen(&self) -> bool {
        let grid = self.grid.borrow();
        !grid.screens.is_empty() && !grid.last_screen
    }

    /// Whether it refuses what is typed: what was typed last did not arrive,
    /// and its session has sent no screen since.
    fn holds_typing_back(&self) -> bool {
        self.refused_typing && !self.has_own_screen()
    }

    /// What it says of typed input that was not sent, or only in part.
    fn unsent(&self) -> Option<&'static str> {
        // A full queue is this view's own: elsewhere only the loss is true.
        let typed = self.typed_lost.map(|said| match said {
            NOT_TAKEN => remote::NOT_SENT,
            said => said,
        });
        let said = [typed, unsent_in(self.said_error())];
        UNSENT.into_iter().find(|one| said.contains(&Some(*one)))
    }

    /// What it says of files that were not pasted.
    fn unpasted(&self) -> Option<&'static str> {
        let said = self.input_rejection.as_ref();
        said.is_some_and(|said| said.contains(NOT_PASTED))
            .then_some(NOT_PASTED)
    }

    /// Use another font or colours. A new font size changes the cell size, so
    /// the session's size is declared again on the next frame.
    pub(crate) fn set_appearance(&mut self, appearance: &Appearance, cx: &mut Context<Self>) {
        let mut grid = self.grid.borrow_mut();
        let same_font = grid.original_font_size == appearance.font_size
            && grid.appearance.font_family == appearance.font_family;
        let unchanged = same_font
            && grid.appearance.foreground == appearance.foreground
            && grid.appearance.background == appearance.background
            && grid.appearance.cursor == appearance.cursor
            && grid.appearance.selection == appearance.selection
            && grid.appearance.selection_text == appearance.selection_text
            && grid.appearance.palette == appearance.palette;
        if unchanged {
            return;
        }
        if grid.appearance.foreground != appearance.foreground
            || grid.appearance.background != appearance.background
        {
            self.panes()
                .set_colors(appearance.foreground, appearance.background);
        }
        if !same_font {
            let cell = cell_size(cx.text_system(), appearance);
            grid.original_cell = cell;
            grid.cell = cell;
            grid.original_font_size = appearance.font_size;
            grid.batch_ascii = is_monospaced(cx.text_system(), appearance);
            grid.font = terminal_font(cx.text_system(), &appearance.font_family);
            grid.requested = None;
        }
        let scaled = grid.appearance.font_size;
        grid.appearance = appearance.clone();
        if same_font {
            grid.appearance.font_size = scaled;
        }
        grid.appearance_gen = grid.appearance_gen.wrapping_add(1);
        drop(grid);
        cx.notify();
    }

    fn panes(&self) -> &dyn Backend {
        self.panes.as_deref().expect("terminal entity is alive")
    }

    pub(crate) fn set_agent_default(&mut self, size: Option<(u16, u16)>, cx: &mut Context<Self>) {
        if self.panes().set_agent_default(size) {
            self.grid.borrow_mut().requested = None;
            cx.notify();
        }
    }

    pub(crate) fn show(&mut self, cx: &mut Context<Self>) {
        self.hidden.set(false);
        self.panes().set_visible(true);
        if self.panes().closed() {
            self.refresh_connection(cx);
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn screen_text(&self) -> String {
        let grid = self.grid.borrow();
        let pane_id = self.input.unwrap_or(self.initial_input);
        let Some(screen) = grid
            .screens
            .get(&pane_id)
            .or_else(|| grid.screens.values().next())
        else {
            return String::new();
        };
        let mut out = String::new();
        for row in 0..screen.rows() {
            if row > 0 {
                out.push('\n');
            }
            for col in 0..screen.cols() {
                if let Some((text, _)) = screen.cell(row, col) {
                    out.push_str(text);
                }
            }
        }
        out
    }

    #[cfg(test)]
    pub(crate) fn screen_size(&self) -> Option<(u16, u16)> {
        let grid = self.grid.borrow();
        let pane_id = self.input.unwrap_or(self.initial_input);
        let screen = grid
            .screens
            .get(&pane_id)
            .or_else(|| grid.screens.values().next())?;
        Some((screen.cols(), screen.rows()))
    }

    #[cfg(test)]
    pub(crate) fn screen_top(&self) -> Option<usize> {
        let grid = self.grid.borrow();
        let pane_id = self.input.unwrap_or(self.initial_input);
        let screen = grid
            .screens
            .get(&pane_id)
            .or_else(|| grid.screens.values().next())?;
        Some(screen.top())
    }

    #[cfg(test)]
    pub(crate) fn screen_cursor(&self) -> Option<(u16, u16)> {
        let grid = self.grid.borrow();
        let pane_id = self.input.unwrap_or(self.initial_input);
        let screen = grid
            .screens
            .get(&pane_id)
            .or_else(|| grid.screens.values().next())?;
        let cursor = screen.cursor();
        Some((cursor.col, cursor.row))
    }

    #[cfg(test)]
    pub(crate) fn transferring(&self) -> bool {
        self.transferring
    }

    #[cfg(test)]
    pub(crate) fn input_error(&self) -> Option<String> {
        self.rejection()
            .or_else(|| self.said_error().map(Into::into))
    }

    /// As if a key were on its way, until [`Self::take_answer`].
    #[cfg(test)]
    pub(crate) fn await_an_answer(&self) {
        self.input_queue.unanswered.borrow_mut().push_back(true);
    }

    /// As if its queue had no room for another input.
    #[cfg(test)]
    pub(crate) fn fill_queue(&self) {
        // Added, as the input answered last may still hold its slot.
        self.input_queue.budget.lock().count += INPUT_SLOTS;
    }

    /// Whether every input it took has been sent or refused.
    pub(crate) fn input_answered(&self) -> bool {
        self.input_queue.is_idle()
    }

    #[cfg(test)]
    pub(crate) fn tag_place(&self) -> Option<Bounds<Pixels>> {
        self.grid.borrow().tag
    }

    #[cfg(test)]
    pub(crate) fn grid_bounds_and_cell(&self) -> Option<(Bounds<Pixels>, Size<Pixels>)> {
        let grid = self.grid.borrow();
        Some((grid.bounds?, grid.cell))
    }

    /// Pause screen copies and UI wakes while the host window is hidden or
    /// occluded, without releasing tmux size contribution (so window occlusion
    /// never triggers `ignore-size` reflows when switching apps).
    pub(crate) fn pause_for_window_hide(&mut self) {
        self.hidden.set(true);
        self.panes().set_visible(false);
    }

    /// A retained hidden view must not constrain a displayed client's size.
    pub(crate) fn hide(&mut self, cx: &mut Context<Self>) {
        self.hidden.set(true);
        self.panes().set_visible(false);
        let mut grid = self.grid.borrow_mut();
        grid.paint_cache.clear();
        grid.a11y_cache.clear();
        if grid.contributes_size && self.panes().ignore_size().is_ok() {
            grid.contributes_size = false;
            // The next paint restores participation even at the same size.
            grid.requested = None;
            cx.notify();
        }
    }

    /// Whether [`Self::hide`] still needs to run (not yet hidden, or an
    /// earlier `ignore_size` call failed and must be retried).
    pub(crate) fn needs_hide(&self) -> bool {
        !self.hidden.get() || self.grid.borrow().contributes_size
    }

    pub(crate) fn suspend_input(&mut self) {
        self.input = None;
        self.leave();
        // Retained output can still receive mouse events while reconnecting.
        // Only the replacement view may accept new terminal input.
        // Keep the drain acknowledgment for the view's shutdown handler.
        self.input_queue.sender.take();
    }

    /// Ends once the session has answered every input it was given.
    pub(crate) fn input_settled(&self) -> impl Future<Output = ()> + use<> {
        let (awaited, settled) = oneshot::channel();
        if !self.input_queue.is_idle() {
            self.input_queue.awaited.replace(Some(awaited));
        }
        // Its sender is only ever dropped: here, with the last answer, or
        // with the view.
        async move {
            let _ = settled.await;
        }
    }

    /// Drain the final update and signal disconnection even in a hidden tab.
    pub(crate) fn refresh_connection(&mut self, cx: &mut Context<Self>) {
        self.take_update();
        if self.panes().is_finished() {
            self.grid.borrow_mut().ended = true;
            self.report_failure();
            if self.embedded && !self.closed_reported {
                self.closed_reported = true;
                cx.emit(Disconnected(self.panes().failure()));
                self.report_settled(cx);
            }
        }
    }

    /// The session's answer to the oldest input on its way: what went wrong.
    pub(crate) fn take_answer(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        let typed = self.input_queue.answered();
        let before_last_paste = self.before_last_paste > 0;
        self.before_last_paste = self.before_last_paste.saturating_sub(1);
        // Whatever the reason, the program misses it: a note it would run at
        // once too. What was typed behind it has an answer of its own.
        if typed
            && error.is_some()
            && !self.input_queue.unanswered.borrow().contains(&true)
            && !self.panes().read_only()
        {
            self.refused_typing = true;
        }
        let same = self.input_error == error;
        let news = if self.said_error().is_some_and(is_paste_refusal) {
            // What the person gives next ends it at once. A good answer is to a
            // scroll, to files dropped before, or to a key before it was said.
            typed && error.is_some()
        } else {
            // A scroll or a click does not bring lost typing back, and a session
            // that drops one only repeats what it said before.
            typed || !same && unsent_in(self.input_error.as_deref()).is_none()
        };
        if news && (std::mem::take(&mut self.answer_dismissed) || !same) {
            self.input_error = error;
            cx.notify();
        }
        if before_last_paste {
            self.dismiss_paste_refusal();
        }
        self.report_settled(cx);
    }

    /// Say once that its session's end has been said and no input is still on
    /// its way.
    fn report_settled(&mut self, cx: &mut Context<Self>) {
        if self.closed_reported && !self.settled_reported && self.input_queue.is_idle() {
            self.settled_reported = true;
            cx.emit(Settled);
        }
    }

    /// Whether the session's windows may differ from the last listing: tmux
    /// reported a change, or the client has gone and reports nothing.
    pub(crate) fn windows_changed(&self) -> bool {
        self.panes().take_windows_changed() || self.panes().is_finished()
    }

    /// While held, an embedded view declares no new size to tmux and scales
    /// what it shows to its bounds. Releasing it declares the size again.
    pub(crate) fn hold_size(&mut self, hold: bool, cx: &mut Context<Self>) {
        let mut grid = self.grid.borrow_mut();
        if grid.hold_size != hold {
            grid.hold_size = hold;
            cx.notify();
        }
    }

    /// The person uses this view. Another client of its session, in another
    /// window or on another machine, may have sized it since: declare this
    /// view's size again, as a terminal's tmux client takes the size back with
    /// the first key. Asked at most once a second for a size the session
    /// keeps, as with `window-size manual`, and not while text is selected,
    /// which a new size clears.
    fn take_size_back(&self, cx: &mut Context<Self>) {
        let mut grid = self.grid.borrow_mut();
        if grid.contributes_size
            && grid
                .asked_back
                .is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(1))
            && !grid.selecting()
            && grid
                .requested
                .is_some_and(|size| size != grid.session_size())
        {
            grid.asked_back = Some(std::time::Instant::now());
            grid.requested = None;
            cx.notify();
        }
    }

    /// As [`Self::take_size_back`], once a click is no longer the first half of
    /// a double click, whose word the new size would clear. The next press, or
    /// the keys or the window going elsewhere, calls it off.
    fn take_size_back_after_click(&mut self, cx: &mut Context<Self>) {
        let wait = cx.background_executor().timer(DOUBLE_CLICK);
        self.click = Some(cx.spawn(async move |view, cx| {
            wait.await;
            let _ = view.update(cx, |view, cx| view.take_size_back(cx));
        }));
    }

    /// The window has come to the front with the keys here. While it was
    /// hidden no new layout arrived, so the size held for the session may be
    /// an old one: declare this view's without going by it.
    fn declare_size_again(&self, cx: &mut Context<Self>) {
        let mut grid = self.grid.borrow_mut();
        if grid.contributes_size && !grid.selecting() && grid.requested.take().is_some() {
            grid.asked_back = Some(std::time::Instant::now());
            cx.notify();
        }
    }

    /// Keep `room` clear at the foot, as under a card over the last output.
    pub(crate) fn clear_foot(&mut self, room: Pixels, cx: &mut Context<Self>) {
        let mut grid = self.grid.borrow_mut();
        if grid.clear_foot != room {
            grid.clear_foot = room;
            cx.notify();
        }
    }

    /// Whether this terminal has keyboard focus.
    pub(crate) fn has_focus(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    /// The pane to type into: the one chosen last if it is still there, else the
    /// first that has a screen.
    fn ready_pane(&self) -> Option<PaneId> {
        let grid = self.grid.borrow();
        let preferred = self.input.unwrap_or(self.initial_input);
        let ready = |id: &PaneId| {
            grid.layout.iter().any(|pane| pane.id == *id) && grid.screens.contains_key(id)
        };
        let panes = grid.layout.iter().map(|pane| pane.id);
        std::iter::once(preferred).chain(panes).find(ready)
    }

    /// Take the keys for what is shown, as a press on it does: to copy it and
    /// scroll, also once its session has ended.
    pub(crate) fn take_keys(&self, window: &mut Window, cx: &mut gpui::App) {
        window.focus(&self.focus, cx);
    }

    /// Take the keys; false while there is no screen to type into.
    pub(crate) fn focus_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.take_update();
        if self.panes().is_finished() {
            return false;
        }
        let Some(input) = self.ready_pane() else {
            return false;
        };
        self.input = Some(input);
        window.focus(&self.focus, cx);
        cx.notify();
        true
    }

    fn report_failure(&mut self) {
        if !self.failure_reported
            && let Some(error) = self.panes().failure()
        {
            eprintln!("terminal connection: {error}");
            self.failure_reported = true;
        }
    }

    fn take_update(&mut self) {
        let Some(update) = self.panes().take_update() else {
            return;
        };
        let replaced = apply_screen_update(&mut self.grid.borrow_mut(), update);
        self.panes().recycle(replaced);
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if copies(key) {
            self.copy(cx);
            cx.stop_propagation();
            return;
        }
        if key.key == "escape"
            && self
                .grid
                .borrow()
                .selection
                .as_ref()
                .is_some_and(|selection| !selection.is_empty())
        {
            self.clear_selection(cx);
            cx.stop_propagation();
            return;
        }
        let paste = (key.modifiers.platform
            && !key.modifiers.control
            && !key.modifiers.alt
            && key.key == "v")
            || (!cfg!(target_os = "macos")
                && key.modifiers.control
                && key.modifiers.shift
                && !key.modifiers.alt
                && key.key == "v")
            || (!cfg!(target_os = "macos")
                && key.modifiers.shift
                && !key.modifiers.control
                && !key.modifiers.alt
                && !key.modifiers.platform
                && key.key == "insert");
        let scrolls = key.modifiers.shift
            && !key.modifiers.control
            && !key.modifiers.alt
            && !key.modifiers.platform
            && matches!(key.key.as_str(), "pageup" | "pagedown" | "home" | "end");
        let Some(input) = self.input.filter(|input| {
            self.grid
                .borrow()
                .layout
                .iter()
                .any(|pane| pane.id == *input)
                && self.grid.borrow().screens.contains_key(input)
                && !self.panes().is_finished()
        }) else {
            // Its session or its pane has ended, or the next one has no screen
            // yet. One that takes no typing has nothing to say of it.
            let typed = paste || (!scrolls && input_key(key, event.is_held).is_some());
            if typed && !self.panes().read_only() {
                if paste {
                    self.end_earlier_paste(cx);
                } else {
                    self.end_paste_refusal(cx);
                }
                self.refuse_typed(cx);
                self.refused_typing = true;
            }
            return;
        };
        let scroll = if scrolls {
            let rows = self
                .grid
                .borrow()
                .screens
                .get(&input)
                .map_or(1, |screen| screen.rows().saturating_sub(1).max(1) as isize);
            match key.key.as_str() {
                "pageup" => Some(Scroll::Lines(-rows)),
                "pagedown" => Some(Scroll::Lines(rows)),
                "home" => Some(Scroll::Top),
                "end" => Some(Scroll::Bottom),
                _ => None,
            }
        } else {
            None
        };
        let operation = if let Some(scroll) = scroll {
            cx.stop_propagation();
            Some(Input::Scroll(scroll))
        } else if paste {
            cx.stop_propagation();
            if let Some(item) = cx.read_from_clipboard() {
                self.paste_clipboard(input, item, cx);
            }
            None
        } else {
            input_key(key, event.is_held)
        };
        if let Some(operation) = operation {
            self.send_input(input, operation, cx);
        }
    }

    /// Copy the selection. Rows out of view are read from the pane's history.
    fn copy(&self, cx: &mut Context<Self>) {
        let grid = self.grid.borrow();
        let Some(selection) = grid
            .selection
            .as_ref()
            .filter(|selection| !selection.is_empty())
        else {
            return;
        };
        if let Some(screen) = grid
            .screens
            .get(&selection.pane)
            .filter(|screen| selection.shown_by(screen))
        {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(selection.text(screen)));
            return;
        }
        let Some(panes) = self.panes.clone() else {
            return;
        };
        let selection = selection.clone();
        let read = cx.background_executor().spawn(async move {
            let rows = panes.read_rows(selection.pane, selection.rows())?;
            Ok::<_, std::io::Error>(selection.shown_by(&rows).then(|| selection.text(&rows)))
        });
        cx.spawn(async move |view, cx| {
            let result = read.await;
            let _ = view.update(cx, |view, cx| match result {
                Ok(Some(text)) => cx.write_to_clipboard(gpui::ClipboardItem::new_string(text)),
                Ok(None) => {
                    view.input_rejection = Some("Not copied: the selected output is no longer in the pane's history. Click the terminal to dismiss.".into());
                    cx.notify();
                }
                Err(error) => {
                    view.input_rejection =
                        Some(format!("Not copied: {error}. Click the terminal to dismiss."));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn send_input(&mut self, input: PaneId, operation: Input, cx: &mut Context<Self>) -> bool {
        if matches!(operation, Input::Paste(_) | Input::Place(_)) {
            self.end_earlier_paste(cx);
        } else if matches!(operation, Input::Key(_)) {
            self.end_paste_refusal(cx);
        }
        self.queue_input(input, operation, cx)
    }

    /// Send what the person gave earlier, as the paths of files that took a
    /// while: what is said of a paste or a note since then stays.
    fn queue_input(&mut self, input: PaneId, operation: Input, cx: &mut Context<Self>) -> bool {
        // It may be the rest of a line whose beginning was refused. How far the
        // session has come cannot be known here: none goes to it before its
        // screen is seen.
        let typed = is_typed(&operation);
        if typed && self.holds_typing_back() {
            // What is said already says as much, or more.
            let said = self.unsent().unwrap_or(remote::NOT_SENT);
            self.typed_lost.get_or_insert(said);
            cx.notify();
            return false;
        }
        // Scrolling keeps the selection: it follows its rows.
        let scroll = matches!(operation, Input::Scroll(_));
        // Both keyboard pastes and drops use the same ordered, bounded queue.
        if self.input_queue.try_send((input, operation)).is_err() {
            // A scroll that is not taken is no loss worth a word, least of all
            // over what is said of typed input.
            if typed {
                self.refused_typing = true;
                // That a part may have arrived says more, and stays.
                if self.typed_lost != Some(remote::SENT_IN_PART) {
                    self.typed_lost = Some(NOT_TAKEN);
                }
                cx.notify();
            } else if !scroll {
                self.input_rejection = Some(until_clicked(NOT_TAKEN));
                cx.notify();
            }
            false
        } else {
            if typed {
                self.refused_typing = false;
            }
            if !scroll {
                self.clear_selection(cx);
            }
            self.take_size_back(cx);
            true
        }
    }

    fn drop_files(
        &mut self,
        paths: &gpui::ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(input) = self.drop_target(window.mouse_position())
            && self.receive_paths(input, paths, cx)
        {
            self.focus_drop(input, window, cx);
            // GPUI consumes every on_drop invocation, including a rejected one.
            // Mark native acceptance only after this terminal accepted the files.
            window.prevent_default();
        }
        cx.stop_propagation();
    }

    /// The pane what is let go at `at` is pasted into: the drawn pane under
    /// it, else, on the inset or a divider, the pane typed in, if drawn.
    fn drop_target(&self, at: gpui::Point<Pixels>) -> Option<PaneId> {
        if self.panes().is_finished() || self.panes().read_only() {
            return None;
        }
        let grid = self.grid.borrow();
        let pane = match grid
            .bounds
            .and_then(|bounds| pane_at(&grid.layout, grid.cell, bounds, at))
        {
            Some(pane) => pane.id,
            None => self.input.unwrap_or(self.initial_input),
        };
        grid.screens.contains_key(&pane).then_some(pane)
    }

    /// Whether a note let go at `at` goes to the session. That may still
    /// refuse one of several lines.
    pub(crate) fn takes_note(
        &self,
        at: gpui::Point<Pixels>,
        has_local_images: bool,
        cx: &gpui::App,
    ) -> bool {
        self.drop_target(at).is_some()
            && !self.holds_typing_back()
            && (!has_local_images || self.reads_local_files(cx))
    }

    /// Whether its session can read this computer's files by their paths.
    fn reads_local_files(&self, cx: &gpui::App) -> bool {
        matches!(self.destination(cx), files::Route::Local)
    }

    /// Set a note's `text` at the prompt of the pane under the pointer, for
    /// the user to send: text with a line ending goes only to a program that
    /// takes bracketed paste. Returns whether the pane took it.
    pub fn place_at_pointer(
        &mut self,
        text: String,
        has_local_images: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if has_local_images && !self.reads_local_files(cx) {
            self.refuse_paste(NOTE_HAS_IMAGES, cx);
            return false;
        }
        let Some(input) = self.drop_target(window.mouse_position()) else {
            return false;
        };
        // Only a paste taken moves the keys to the pane.
        let pasted = self.send_input(input, Input::Place(text), cx);
        if pasted {
            self.focus_drop(input, window, cx);
        }
        pasted
    }

    /// Say `why` what the person gives now does not go to the session.
    fn refuse_paste(&mut self, why: &'static str, cx: &mut Context<Self>) {
        self.end_earlier_paste(cx);
        self.not_given = Some(why);
    }

    /// Why an earlier paste or note was refused is not said of the one given
    /// now, also if the session has yet to answer it.
    fn end_earlier_paste(&mut self, cx: &mut Context<Self>) {
        self.end_paste_refusal(cx);
        self.before_last_paste = self.input_queue.unanswered.borrow().len();
        cx.notify();
    }

    /// The person goes on: why a paste or a note was refused is no longer said.
    /// Every key comes here, so nothing is drawn again unless it was.
    fn end_paste_refusal(&mut self, cx: &mut Context<Self>) {
        if self.not_given.is_some() || self.said_error().is_some_and(is_paste_refusal) {
            self.dismiss_paste_refusal();
            self.not_given = None;
            cx.notify();
        }
    }

    /// As a click does, but only if a paste or a note was refused.
    fn dismiss_paste_refusal(&mut self) {
        let error = self.input_error.as_deref();
        self.answer_dismissed |= error.is_some_and(is_paste_refusal);
    }

    fn focus_drop(&mut self, input: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        self.input = Some(input);
        window.focus(&self.focus, cx);
        cx.emit(Focus);
        cx.notify();
    }

    fn clear_selection(&mut self, cx: &mut Context<Self>) {
        if self.grid.borrow_mut().selection.take().is_some() {
            cx.notify();
        }
    }

    fn selection_move(
        &mut self,
        event: &gpui::MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.mouse_move(event, window, cx);
        self.follow_address(window, cx);
        self.drop_dragged_address(event.position);
        let mut grid = self.grid.borrow_mut();
        let Some(pane) = grid
            .selection
            .as_ref()
            .filter(|selection| selection.dragging)
            .map(|selection| selection.pane)
        else {
            return;
        };
        if !event.dragging() {
            return;
        }
        self.drag = Some(event.position);
        if grid.drag_selection_to(event.position) {
            cx.notify();
        }
        let overflow = grid.overflow(pane, event.position);
        drop(grid);
        if overflow != 0 && !self.autoscrolling {
            self.autoscrolling = true;
            cx.spawn(async move |view, cx| {
                while view
                    .update(cx, |view, cx| view.autoscroll(cx))
                    .unwrap_or(false)
                {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(50))
                        .await;
                }
            })
            .detach();
        }
    }

    /// To be told in each frame, as it is laid out, of all that the pane holds.
    /// A header of this `height`, if any, lies over its top while the pointer is
    /// in it.
    pub(crate) fn header(&self, height: Option<Pixels>) -> impl Fn(&[Bounds<Pixels>]) + use<> {
        let grid = Rc::clone(&self.grid);
        move |held| {
            let top = held.iter().map(|held| held.top()).min();
            grid.borrow_mut().header_foot = top.zip(height).map(|(top, height)| top + height);
        }
    }

    /// To be told in each frame, as it is laid out, of all that is drawn over
    /// the foot of the terminal.
    pub(crate) fn cover(&self) -> impl Fn(&[Bounds<Pixels>]) + use<> {
        let grid = Rc::clone(&self.grid);
        move |drawn| grid.borrow_mut().covered_from = drawn.iter().map(|drawn| drawn.top()).min()
    }

    /// To be told in each frame, as it is laid out, where the tag over the terminal
    /// lies.
    pub(crate) fn tag(&self) -> impl Fn(&[Bounds<Pixels>]) + use<> {
        let grid = Rc::clone(&self.grid);
        move |drawn| grid.borrow_mut().tag = drawn.first().copied()
    }

    /// Draw anew when another address, or none, is to be underlined.
    pub(crate) fn follow_address(&self, window: &Window, cx: &mut Context<Self>) {
        let grid = self.grid.borrow();
        if grid.address_pointed_at(window) != grid.pointed {
            cx.notify();
        }
    }

    /// A pointer that leaves the address it pressed does not open it any more.
    fn drop_dragged_address(&mut self, position: gpui::Point<Pixels>) {
        self.pressed_address
            .take_if(|(_, drawn)| !drawn.iter().any(|row| row.contains(&position)));
    }

    /// While a selection is dragged past its pane's top or bottom, scroll the
    /// pane toward the pointer and extend the selection to the edge. Returns
    /// whether to continue.
    fn autoscroll(&mut self, cx: &mut Context<Self>) -> bool {
        let mut grid = self.grid.borrow_mut();
        let target = self.drag.zip(
            grid.selection
                .as_ref()
                .filter(|selection| selection.dragging)
                .map(|selection| selection.pane),
        );
        let rows = target.map_or(0, |(position, pane)| grid.overflow(pane, position));
        let Some((position, pane)) = target.filter(|_| rows != 0) else {
            self.autoscrolling = false;
            return false;
        };
        grid.drag_selection_to(position);
        drop(grid);
        let _ = self
            .input_queue
            .try_send((pane, Input::Scroll(Scroll::Lines(rows))));
        cx.notify();
        true
    }

    fn selection_up(
        &mut self,
        event: &gpui::MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.mouse_up(event, window);
        self.drag = None;
        self.drop_dragged_address(event.position);
        if let Some((url, _)) = self.pressed_address.take() {
            cx.open_url(&url);
        }
        let mut grid = self.grid.borrow_mut();
        if grid
            .selection
            .as_ref()
            .is_some_and(|selection| selection.dragging)
        {
            grid.drag_selection_to(event.position);
        }
        if let Some(selection) = &mut grid.selection {
            selection.dragging = false;
        }
        if grid.selection.as_ref().is_some_and(Selection::is_empty) {
            grid.selection = None;
        }
        drop(grid);
        cx.notify();
    }

    /// The keys or the window go elsewhere: a held button is let go, and the
    /// last click asks for nothing any more.
    fn leave(&mut self) {
        self.click = None;
        self.pressed_address = None;
        self.release_mouse();
    }

    fn release_mouse(&mut self) {
        if let Some((pane, button, pointer)) = self.program_press.take() {
            let _ = self
                .input_queue
                .try_send((pane, Input::Mouse(pointer, MouseAction::Release(button))));
        }
    }

    fn mouse_down(
        &mut self,
        pane: PaneId,
        button: Button,
        pointer: Pointer,
        cx: &mut Context<Self>,
    ) {
        // One application gesture at a time. A second button does not retarget it.
        if self.program_press.is_some() || self.panes().is_finished() {
            return;
        }
        if self
            .input_queue
            .try_send((pane, Input::Mouse(pointer, MouseAction::Press(button))))
            .is_ok()
        {
            self.program_press = Some((pane, button, pointer));
        } else {
            self.input_rejection = Some("Click was not sent: terminal queue is busy or disconnected. Click the terminal to dismiss.".into());
            cx.notify();
        }
    }

    fn mouse_move(
        &mut self,
        event: &gpui::MouseMoveEvent,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        if let Some((pane, button, previous)) = self.program_press {
            // Backends report one pressed button, not the complete held set.
            // Only this button's up event or explicit cancellation ends ownership.
            let pointer = drag_pointer(
                &self.grid.borrow(),
                pane,
                event.position,
                window.scale_factor(),
                event.modifiers,
            )
            .unwrap_or(previous);
            self.program_press = Some((pane, button, pointer));
            // Intermediate motions may be dropped under pressure; the final release
            // retains its reserved queue slot and last pointer position.
            let _ = self
                .input_queue
                .try_send((pane, Input::Mouse(pointer, MouseAction::Move(Some(button)))));
        }
    }

    fn hover_mouse(
        &mut self,
        event: &gpui::MouseMoveEvent,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        if self.program_press.is_none() && event.pressed_button.is_none() {
            let grid = self.grid.borrow();
            if grid
                .selection
                .as_ref()
                .is_some_and(|selection| !selection.is_empty())
            {
                return;
            }
            let Some(pane) = grid.bounds.and_then(|bounds| {
                hit_pane(
                    &grid.layout,
                    &grid.screens,
                    grid.cell,
                    bounds,
                    event.position,
                )
            }) else {
                return;
            };
            if !grid.screens[&pane].mouse_input() {
                return;
            }
            if let Some(pointer) = pointer_at(
                &grid,
                pane,
                event.position,
                window.scale_factor(),
                event.modifiers,
            ) {
                let _ = self
                    .input_queue
                    .try_send((pane, Input::Mouse(pointer, MouseAction::Move(None))));
            }
        }
    }

    fn mouse_up(&mut self, event: &gpui::MouseUpEvent, window: &mut Window) {
        let Some((pane, button, previous)) = self.program_press else {
            return;
        };
        if !mouse_button(event.button)
            .is_some_and(|released| ends_mouse_gesture(button, released, cfg!(target_os = "macos")))
        {
            return;
        }
        let pointer = drag_pointer(
            &self.grid.borrow(),
            pane,
            event.position,
            window.scale_factor(),
            event.modifiers,
        )
        .unwrap_or(previous);
        self.program_press = Some((pane, button, pointer));
        self.release_mouse();
    }

    fn secondary_down(
        &mut self,
        event: &gpui::MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let grid = self.grid.borrow();
        if event.modifiers.shift
            || grid
                .selection
                .as_ref()
                .is_some_and(|selection| !selection.is_empty())
        {
            return;
        }
        let Some(pane) = grid.bounds.and_then(|bounds| {
            hit_pane(
                &grid.layout,
                &grid.screens,
                grid.cell,
                bounds,
                event.position,
            )
        }) else {
            return;
        };
        if !grid.screens[&pane].mouse_input() {
            return;
        }
        let pointer = pointer_at(
            &grid,
            pane,
            event.position,
            window.scale_factor(),
            event.modifiers,
        );
        drop(grid);
        if let Some(pointer) = pointer {
            self.input = Some(pane);
            window.focus(&self.focus, cx);
            self.mouse_down(pane, mouse_button(event.button).unwrap(), pointer, cx);
        }
    }

    fn secondary_up(
        &mut self,
        event: &gpui::MouseUpEvent,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        // macOS reports the release of a left press so once Control is held.
        self.pressed_address = None;
        self.mouse_up(event, window);
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_connection(cx);
        if self.panes().is_finished() && !self.embedded {
            // The client has gone: close once this frame, which shows its last
            // output, has been drawn.
            window.on_next_frame(|_, cx| cx.quit());
        }
        if self.pointer_subscriptions.is_empty() {
            self.pointer_subscriptions
                .push(cx.on_blur(&self.focus, window, |view, _, _| view.leave()));
            self.pointer_subscriptions
                .push(cx.observe_window_activation(window, |view, window, cx| {
                    if !window.is_window_active() {
                        view.leave();
                    } else if view.focus.is_focused(window) {
                        view.declare_size_again(cx);
                    }
                }));
        }
        let grid = Rc::clone(&self.grid);
        let accessible_grid = Rc::clone(&self.grid);
        let display_scale = window.scale_factor();
        let input = self.input.filter(|_| !self.panes().is_finished());
        let selection_move = Rc::new(cx.listener(Self::selection_move));
        let background = self.grid.borrow().appearance.background;
        let embedded = self.embedded;
        let panes = self.panes.clone();
        // When the pane keeps room for a card it draws the notice with it.
        let has_card = self.grid.borrow().clear_foot > px(0.);
        {
            let mut grid = self.grid.borrow_mut();
            grid.covered_from = None;
            grid.tag = None;
        }
        let cover = self.cover();
        div()
            .id(("terminal-input", cx.entity_id()))
            .size_full()
            // A pane card's sides; a window of its own fits its grid exactly.
            .when(self.embedded, |el| el.px(px(SIDE_INSET)))
            .overflow_hidden()
            .relative()
            .bg(background)
            .track_focus(&self.focus)
            .when_some(input, |element, pane| {
                element
                    .role(gpui::Role::Terminal)
                    .aria_label("Terminal input")
                    .a11y_synthetic_children(move |builder| {
                        accessibility::terminal(
                            builder,
                            &mut accessible_grid.borrow_mut(),
                            pane,
                            display_scale,
                            embedded,
                        );
                    })
            })
            .on_key_down(cx.listener(Self::key_down))
            .capture_any_mouse_down(cx.listener(|view, _, _, _| {
                view.click = None;
                view.pressed_address = None;
            }))
            .capture_any_mouse_up(cx.listener(|view, _, _, cx| view.take_size_back_after_click(cx)))
            .on_action(cx.listener(|view, _: &crate::desktop::Copy, _, cx| view.copy(cx)))
            .on_drop(cx.listener(Self::drop_files))
            .on_mouse_move(cx.listener(Self::hover_mouse))
            .on_modifiers_changed(cx.listener(|view, _, window, cx| {
                view.follow_address(window, cx);
            }))
            .on_scroll_wheel(
                cx.listener(|view, event: &gpui::ScrollWheelEvent, window, cx| {
                    view.take_size_back(cx);
                    let previous_gesture = view.wheel_gesture.id();
                    let gesture = matches!(event.delta, gpui::ScrollDelta::Pixels(_)).then(|| {
                        view.wheel_gesture
                            .update(event.touch_phase, std::time::Instant::now())
                    });
                    if gesture.is_some_and(|id| id != previous_gesture) {
                        view.wheel = None;
                    }
                    let grid = view.grid.borrow();
                    let Some(pane) = grid.bounds.and_then(|bounds| {
                        hit_pane(
                            &grid.layout,
                            &grid.screens,
                            grid.cell,
                            bounds,
                            event.position,
                        )
                    }) else {
                        view.wheel = None;
                        return;
                    };
                    if gesture.is_some() && !view.wheel_gesture.accepts(pane) {
                        cx.stop_propagation();
                        return;
                    }
                    let Some(mut pointer) = pointer_at(
                        &grid,
                        pane,
                        event.position,
                        window.scale_factor(),
                        event.modifiers,
                    ) else {
                        return;
                    };
                    pointer.gesture = gesture;
                    if gesture.is_some() {
                        pointer.shift = view
                            .wheel_gesture
                            .keep_local(pointer.shift || !grid.screens[&pane].mouse_input());
                    }
                    let delta = match event.delta {
                        gpui::ScrollDelta::Pixels(delta) => {
                            f32::from(delta.y) / f32::from(grid.cell.height).max(1.0)
                        }
                        gpui::ScrollDelta::Lines(delta) => delta.y,
                    };
                    // Scrolling history keeps the selection on its rows; a wheel
                    // the program receives may redraw them.
                    let local = pointer.shift || !grid.screens[&pane].mouse_input();
                    drop(grid);
                    if !local {
                        view.clear_selection(cx);
                    }
                    let previous = view
                        .wheel
                        .filter(|(id, _)| *id == pane)
                        .map_or(0.0, |(_, rows)| rows);
                    let accumulated = previous - delta;
                    let rows = accumulated.trunc() as isize;
                    view.wheel = Some((pane, accumulated - rows as f32));
                    if rows != 0 || pointer.gesture.is_some() {
                        // One that is not taken says nothing, as in `send_input`,
                        // and its rows are not saved up for a later jump.
                        let _ = view
                            .input_queue
                            .try_send((pane, Input::Wheel(pointer, rows)));
                    }
                    cx.stop_propagation();
                }),
            )
            .capture_any_mouse_down(|_, window, _| window.prevent_default())
            .on_mouse_down(gpui::MouseButton::Right, cx.listener(Self::secondary_down))
            .on_mouse_down(gpui::MouseButton::Middle, cx.listener(Self::secondary_down))
            .on_mouse_up(gpui::MouseButton::Right, cx.listener(Self::secondary_up))
            .on_mouse_up_out(gpui::MouseButton::Right, cx.listener(Self::secondary_up))
            .on_mouse_up(gpui::MouseButton::Middle, cx.listener(Self::secondary_up))
            .on_mouse_up_out(gpui::MouseButton::Middle, cx.listener(Self::secondary_up))
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(Self::selection_up))
            .on_mouse_up_out(gpui::MouseButton::Left, cx.listener(Self::selection_up))
            .on_mouse_down_out(cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                if event.button == gpui::MouseButton::Left {
                    view.clear_selection(cx);
                }
            }))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|view, event: &gpui::MouseDownEvent, window, cx| {
                    // track_focus otherwise focuses the entire div, including
                    // blank padding and separators. Only a ready cell can arm input.
                    window.prevent_default();
                    let mut grid = view.grid.borrow_mut();
                    let hit = grid.bounds.and_then(|bounds| {
                        hit_pane(
                            &grid.layout,
                            &grid.screens,
                            grid.cell,
                            bounds,
                            event.position,
                        )
                    });
                    if view.program_press.is_some() {
                        return;
                    }
                    view.typed_lost = None;
                    view.input_rejection = None;
                    view.not_given = None;
                    view.answer_dismissed = true;
                    let mut program_pointer = None;
                    let finished = view.panes().is_finished();
                    view.input = hit.filter(|_| !finished);
                    // An ended session takes no input, but its panes are searched.
                    if let Some(pane) = hit.filter(|_| finished) {
                        view.initial_input = pane;
                    }
                    let address = (event.modifiers.secondary() && event.click_count == 1)
                        .then(|| grid.underlined_at(event.position))
                        .flatten();
                    view.pressed_address = address.map(|url| (url, grid.underlined.clone()));
                    if view.pressed_address.is_some() {
                        // As any click outside it does.
                        let inside =
                            hit.zip(grid.selection.as_ref())
                                .is_some_and(|(pane, selection)| {
                                    selection.pane == pane
                                        && selection_point(&grid, pane, event.position, false)
                                            .is_some_and(|(row, col)| {
                                                selection.contains(&grid.screens[&pane], row, col)
                                            })
                                });
                        if !inside {
                            grid.selection = None;
                        }
                        window.focus(&view.focus, cx);
                    } else if let Some(pane) = hit {
                        let (row, cell) =
                            selection_point(&grid, pane, event.position, false).unwrap();
                        let screen = &grid.screens[&pane];
                        let current = grid
                            .selection
                            .as_ref()
                            .filter(|selection| selection.pane == pane && !selection.is_empty());
                        // Shift-click extends the selection, also after scrolling.
                        let extend =
                            event.modifiers.shift && event.click_count == 1 && current.is_some();
                        let keep = event.click_count == 1
                            && current
                                .is_some_and(|selection| selection.contains(screen, row, cell));
                        if extend {
                            grid.selection.as_mut().unwrap().dragging = true;
                            grid.drag_selection_to(event.position);
                        } else if grid.screens[&pane].mouse_input()
                            && !event.modifiers.shift
                            && !keep
                        {
                            grid.selection = None;
                            program_pointer = pointer_at(
                                &grid,
                                pane,
                                event.position,
                                window.scale_factor(),
                                event.modifiers,
                            );
                        } else if keep {
                            grid.selection.as_mut().unwrap().dragging = false;
                        } else {
                            let (row, col) =
                                selection_point(&grid, pane, event.position, event.click_count < 2)
                                    .unwrap();
                            let screen = &grid.screens[&pane];
                            let selection = grid
                                .selection
                                .as_ref()
                                .filter(|selection| {
                                    event.click_count >= 2
                                        && selection.pane == pane
                                        && !selection.is_empty()
                                })
                                .map(|selection| {
                                    selection.reselect(screen, row, col, event.click_count)
                                })
                                .unwrap_or_else(|| {
                                    Selection::new(pane, screen, row, col, event.click_count)
                                });
                            grid.selection = Some(selection);
                        }
                        window.focus(&view.focus, cx);
                    } else {
                        grid.selection = None;
                        window.blur(cx);
                    }
                    drop(grid);
                    if let (Some(pane), Some(pointer)) = (hit, program_pointer) {
                        view.mouse_down(pane, Button::Left, pointer, cx);
                    }
                    cx.notify();
                }),
            )
            .child(
                canvas(
                    |bounds, window, _| window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal),
                    move |bounds, hitbox, window, cx| {
                        let mut grid = grid.borrow_mut();
                        if embedded {
                            // Size the session to this leaf as a terminal of
                            // these bounds would, then scale only until tmux
                            // reports the new layout.
                            let size = cells_in(bounds.size, grid.original_cell);
                            if !grid.hold_size
                                && grid.requested != Some(size)
                                && let Some(panes) = &panes
                                && panes.set_size(size.0, size.1).is_ok()
                            {
                                grid.requested = Some(size);
                                grid.contributes_size = true;
                            }
                            grid.fit(bounds);
                        }
                        grid.lifted = grid.lift(bounds.size.height);
                        // Down to the view's own foot, so that a click there
                        // finds the row drawn under it.
                        let bounds = Bounds::from_corners(
                            bounds.origin - point(px(0.), grid.lifted),
                            bounds.bottom_right(),
                        );
                        grid.bounds = Some(bounds);
                        grid.pointed = hitbox
                            .is_hovered(window)
                            .then(|| grid.address_pointed_at(window))
                            .flatten();
                        if grid.pointed.is_some() {
                            window.set_cursor_style(gpui::CursorStyle::PointingHand, &hitbox);
                        }
                        grid.paint(bounds, window, cx);
                        // The element's hovered-only move handler loses drags
                        // outside its bounds. Register during paint for the
                        // whole window and clamp to the selected pane instead.
                        let listener = Rc::clone(&selection_move);
                        window.on_mouse_event(
                            move |event: &gpui::MouseMoveEvent, phase, window, cx| {
                                if phase == gpui::DispatchPhase::Capture {
                                    listener(event, window, cx);
                                }
                            },
                        );
                    },
                )
                .size_full(),
            )
            .when(!has_card, |el| {
                el.when_some(self.message_line(), |el, line| {
                    el.child(
                        line.absolute()
                            .bottom_0()
                            .left_0()
                            .on_children_prepainted(move |words, _, _| cover(&words)),
                    )
                })
            })
    }
}

/// What is said of typed input that was not sent, or only in part.
const UNSENT: [&str; 2] = [remote::SENT_IN_PART, remote::NOT_SENT];

/// The sentence of [`UNSENT`] that `message` begins with.
fn unsent_in(message: Option<&str>) -> Option<&'static str> {
    let message = message?;
    UNSENT.into_iter().find(|said| message.starts_with(said))
}

/// What is said of input the view's own queue did not take.
const NOT_TAKEN: &str = "Input was not sent: terminal queue is busy or disconnected.";

/// What is said of a note whose images the session can't be given.
const NOTE_HAS_IMAGES: &str =
    "Note not pasted. Paste or drop images directly into the agent’s terminal.";

/// What is said of files whose paths a paste can't carry as they are.
const NAME_NOT_PASTED: &str = "No paths were pasted. A file or folder name has a line break or \
     another character that can’t be pasted. Rename it, then try again.";

/// Whether `error` is why a paste or a note was refused.
fn is_paste_refusal(error: &str) -> bool {
    crate::panes::PASTE_REFUSALS.contains(&error)
}

/// What is said while files are on their way to the agent (`files.rs`).
const SENDING_FILES: &str = "Sending files to the agent…";

/// What a transfer that outlived its session says of its files (`files.rs`).
const NOT_PASTED: &str = "The agent or pane changed. No paths were pasted.";

/// A message that stays until the terminal is clicked. It may say so already.
fn until_clicked(said: &str) -> String {
    const CLICK: &str = " Click the terminal to dismiss.";
    format!("{}{CLICK}", said.strip_suffix(CLICK).unwrap_or(said))
}

/// The message painted over a terminal, if any. `finished` is whether its
/// session has ended and its last output was drawn, `closed` whether its
/// client has exited, and `failure` why; each is read only when needed,
/// so a live terminal's frame reads the session's state once. While
/// `quiet`, as when its agent restarts, an ended session's failure is no
/// error, nor is input that failed because of it. That typed input was not
/// sent, or only in part, is still said, and so is a rejection of input, the
/// two together. Why a paste or a note was refused is said beside a rejection
/// too, which hides any other error of input.
fn painted(
    rejection: Option<&str>,
    input_error: Option<&str>,
    quiet: bool,
    finished: impl Fn() -> bool,
    closed: impl Fn() -> bool,
    failure: impl Fn() -> Option<String>,
) -> Option<String> {
    let unsent = unsent_in(input_error);
    let ended_quietly = || quiet && (finished() || closed() || failure().is_some());
    if let Some(rejection) = rejection {
        let refused = || input_error.filter(|error| is_paste_refusal(error) && !ended_quietly());
        return Some(match unsent.or_else(refused) {
            Some(said) if !rejection.starts_with(said) => format!("{said} {rejection}"),
            _ => rejection.into(),
        });
    }
    if let Some(error) = input_error
        && (unsent.is_some() || !ended_quietly())
    {
        return Some(error.into());
    }
    (finished() && !quiet).then(|| failure().unwrap_or_else(|| "Session disconnected.".into()))
}

pub(crate) struct InputQueue {
    sender: Option<std::sync::mpsc::Sender<(PaneId, Input, Arc<InputReservation>)>>,
    drained: Option<std::sync::mpsc::Receiver<()>>,
    budget: Arc<InputBudget>,
    /// Of each input taken whose result has not been [`Self::answered`],
    /// the oldest first, whether it was typed.
    unanswered: RefCell<VecDeque<bool>>,
    /// Told once there is none of these.
    awaited: RefCell<Option<oneshot::Sender<()>>>,
}

/// Whether the program misses `input` if it is lost, unlike a scroll or a click.
fn is_typed(input: &Input) -> bool {
    matches!(input, Input::Key(_) | Input::Paste(_) | Input::Place(_))
}

/// The least an ended session's text is scaled to fit a narrower view.
const ENDED_SCALE: f32 = 0.8;

// Queued + in-flight inputs per view, and how many of them may be scrolls: a
// trackpad sends more than a slow terminal takes, and a key, a click or a paste
// must still find room behind it.
const INPUT_SLOTS: usize = 64;
const SCROLL_SLOTS: usize = INPUT_SLOTS / 2;
// Normal queued + in-flight byte budget per view.
const INPUT_BYTES: usize = 8 * 1024 * 1024;
// Pastes and dropped notes larger than this use a single separate oversized
// slot so they do not crowd out preceding or following keys.
const OVERSIZED_PASTE_THRESHOLD: usize = 4 * 1024 * 1024;

#[derive(Default)]
struct BudgetState {
    count: usize,
    scrolls: usize,
    bytes: usize,
    oversized: bool,
}

#[derive(Default)]
struct InputBudget {
    state: std::sync::Mutex<BudgetState>,
}

impl InputBudget {
    fn lock(&self) -> std::sync::MutexGuard<'_, BudgetState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub(crate) struct InputReservation {
    budget: Arc<InputBudget>,
    bytes: usize,
    oversized: bool,
    scroll: bool,
}

impl Drop for InputReservation {
    fn drop(&mut self) {
        let mut state = self.budget.lock();
        if self.oversized {
            debug_assert!(state.oversized);
            state.oversized = false;
        } else {
            state.bytes -= self.bytes;
        }
        state.count -= 1;
        state.scrolls -= usize::from(self.scroll);
    }
}

impl InputQueue {
    fn close(&mut self) -> Option<std::sync::mpsc::Receiver<()>> {
        self.sender.take();
        self.drained.take()
    }

    pub(crate) fn try_send(&self, event: (PaneId, Input)) -> Result<(), ()> {
        let sender = self.sender.as_ref().ok_or(())?;
        // A view owns at most one outstanding press. Its release must fit even
        // when ordinary input has filled every slot.
        let release = matches!(event.1, Input::Mouse(_, MouseAction::Release(_)));
        let limit = INPUT_SLOTS + usize::from(release);
        let scroll = matches!(event.1, Input::Scroll(_) | Input::Wheel(..));
        let bytes = event.1.size();
        let is_paste = matches!(event.1, Input::Paste(_) | Input::Place(_));
        let typed = is_typed(&event.1);
        let byte_limit = INPUT_BYTES + if release { 64 } else { 0 };
        let oversized = {
            let mut state = self.budget.lock();
            if state.count >= limit || (scroll && state.scrolls >= SCROLL_SLOTS) {
                return Err(());
            }
            if is_paste && bytes > OVERSIZED_PASTE_THRESHOLD {
                if state.oversized {
                    return Err(());
                }
                state.oversized = true;
                state.count += 1;
                true
            } else {
                let Some(total) = state.bytes.checked_add(bytes).filter(|&t| t <= byte_limit)
                else {
                    return Err(());
                };
                state.bytes = total;
                state.count += 1;
                state.scrolls += usize::from(scroll);
                false
            }
        };
        let reservation = Arc::new(InputReservation {
            budget: Arc::clone(&self.budget),
            bytes: if oversized { 0 } else { bytes },
            oversized,
            scroll,
        });
        sender
            .send((event.0, event.1, reservation))
            .map_err(|_| ())?;
        self.unanswered.borrow_mut().push_back(typed);
        Ok(())
    }

    /// The result of the oldest input has been reported. Whether it was typed.
    fn answered(&self) -> bool {
        let oldest = self.unanswered.borrow_mut().pop_front();
        if self.is_idle() {
            self.awaited.take();
        }
        oldest.expect("an input was on its way")
    }

    /// Whether the result of every input it took has been [`Self::answered`].
    fn is_idle(&self) -> bool {
        self.unanswered.borrow().is_empty()
    }
}

pub(crate) fn input_queue<B: Backend + ?Sized + 'static>(
    panes: Arc<B>,
    report: impl Fn(Option<String>) + Send + 'static,
) -> InputQueue {
    let (sender, pending) = std::sync::mpsc::channel::<(PaneId, Input, Arc<InputReservation>)>();
    let (finished, drained) = std::sync::mpsc::channel();
    let budget = Arc::new(InputBudget::default());
    std::thread::spawn(move || {
        while let Ok((pane, input, reservation)) = pending.recv() {
            // A retired pane is a local rejection, not a failed connection.
            let failed = panes
                .send_reserved_input(pane, input, Some(Arc::clone(&reservation)))
                .err();
            let kind = failed.as_ref().map(std::io::Error::kind);
            let said = failed.map(|e| e.to_string());
            report(said.clone());
            // What waited behind it may be the rest of a line, and the session
            // may take input again by now.
            if kind == Some(std::io::ErrorKind::NotConnected) {
                while pending.try_recv().is_ok() {
                    report(said.clone());
                }
            }
        }
        let _ = finished.send(());
    });
    InputQueue {
        sender: Some(sender),
        drained: Some(drained),
        budget,
        unanswered: Default::default(),
        awaited: Default::default(),
    }
}

fn ends_mouse_gesture(pressed: Button, released: Button, macos: bool) -> bool {
    // macOS GPUI independently remaps Control-left down/up and erases Control.
    // It cannot distinguish that release from a physical right-button release.
    // End either left/right gesture with its original encoded button; simultaneous
    // left/right chords are unsupported on this backend.
    pressed == released || (macos && pressed != Button::Middle && released != Button::Middle)
}

fn mouse_button(button: gpui::MouseButton) -> Option<Button> {
    match button {
        gpui::MouseButton::Left => Some(Button::Left),
        gpui::MouseButton::Middle => Some(Button::Middle),
        gpui::MouseButton::Right => Some(Button::Right),
        _ => None,
    }
}

fn drag_pointer(
    grid: &Grid,
    id: PaneId,
    position: gpui::Point<Pixels>,
    scale: f32,
    mods: gpui::Modifiers,
) -> Option<Pointer> {
    let pane = grid
        .layout
        .iter()
        .find(|pane| pane.id == id && pane.cols > 0 && pane.rows > 0)?;
    let bounds = grid.bounds?;
    let left = bounds.origin.x + grid.cell.width * f32::from(pane.left);
    let top = bounds.origin.y + grid.cell.height * f32::from(pane.top);
    let position = point(
        position.x.clamp(
            left,
            left + grid.cell.width * (f32::from(pane.cols) - 0.001),
        ),
        position
            .y
            .clamp(top, top + grid.cell.height * (f32::from(pane.rows) - 0.001)),
    );
    pointer_at(grid, id, position, scale, mods)
}

fn hit_pane(
    layout: &[PaneLayout],
    screens: &HashMap<PaneId, Screen>,
    cell: Size<Pixels>,
    bounds: Bounds<Pixels>,
    position: gpui::Point<Pixels>,
) -> Option<PaneId> {
    pane_at(layout, cell, bounds, position)
        .map(|pane| pane.id)
        .filter(|id| screens.contains_key(id))
}

/// The pane laid out at `position`, drawn yet or not.
fn pane_at(
    layout: &[PaneLayout],
    cell: Size<Pixels>,
    bounds: Bounds<Pixels>,
    position: gpui::Point<Pixels>,
) -> Option<&PaneLayout> {
    if !bounds.contains(&position) {
        return None;
    }
    let position = position - bounds.origin;
    let col = f32::from(position.x) / f32::from(cell.width);
    let row = f32::from(position.y) / f32::from(cell.height);
    layout.iter().find(|pane| {
        col >= f32::from(pane.left)
            && col < f32::from(pane.left) + f32::from(pane.cols)
            && row >= f32::from(pane.top)
            && row < f32::from(pane.top) + f32::from(pane.rows)
    })
}

fn pointer_at(
    grid: &Grid,
    id: PaneId,
    position: gpui::Point<Pixels>,
    scale: f32,
    mods: gpui::Modifiers,
) -> Option<Pointer> {
    let bounds = grid.bounds?;
    if hit_pane(&grid.layout, &grid.screens, grid.cell, bounds, position) != Some(id) {
        return None;
    }
    let pane = grid.layout.iter().find(|pane| pane.id == id)?;
    let position = position - bounds.origin;
    Some(Pointer {
        x: f32::from(position.x) / f32::from(grid.cell.width) - f32::from(pane.left),
        y: f32::from(position.y) / f32::from(grid.cell.height) - f32::from(pane.top),
        cols: pane.cols,
        rows: pane.rows,
        cell_width: (f32::from(grid.cell.width) * scale).round().max(1.0) as u32,
        cell_height: (f32::from(grid.cell.height) * scale).round().max(1.0) as u32,
        shift: mods.shift,
        control: mods.control,
        alt: mods.alt,
        gesture: None,
    })
}

fn selection_point(
    grid: &Grid,
    id: PaneId,
    position: gpui::Point<Pixels>,
    boundary: bool,
) -> Option<(u16, u16)> {
    let pane = grid
        .layout
        .iter()
        .find(|pane| pane.id == id && pane.cols > 0 && pane.rows > 0)?;
    let position = position - grid.bounds?.origin;
    let (width, height) = (f32::from(grid.cell.width), f32::from(grid.cell.height));
    let x = f32::from(position.x) / width - f32::from(pane.left);
    let y = f32::from(position.y) / height - f32::from(pane.top);
    // Not above the view's top, where the rows drawn up are clipped.
    let top = if grid.lifted > px(0.) {
        (f32::from(grid.lifted) / height).round() - f32::from(pane.top)
    } else {
        0.0
    };
    let row = y.floor().max(top).clamp(0.0, f32::from(pane.rows - 1)) as u16;
    let col = selection_column(x, pane.cols, boundary);
    Some((row, col))
}

fn selection_column(x: f32, cols: u16, boundary: bool) -> u16 {
    (x + if boundary { 0.5 } else { 0.0 }).floor().clamp(
        0.0,
        f32::from(if boundary {
            cols
        } else {
            cols.saturating_sub(1)
        }),
    ) as u16
}

impl Grid {
    /// Extend the selection to `position`, clamped to its pane.
    fn drag_selection_to(&mut self, position: gpui::Point<Pixels>) -> bool {
        let Some((pane, boundary)) = self
            .selection
            .as_ref()
            .map(|selection| (selection.pane, selection.uses_boundaries()))
        else {
            return false;
        };
        let Some((row, col)) = selection_point(self, pane, position, boundary) else {
            return false;
        };
        let (Some(screen), Some(selection)) = (self.screens.get(&pane), self.selection.as_mut())
        else {
            return false;
        };
        selection.extend(screen, row, col);
        true
    }

    /// Rows to scroll `pane` while a drag is past its top (negative) or its
    /// bottom: more the further the pointer is, up to a few rows a step.
    fn overflow(&self, pane: PaneId, position: gpui::Point<Pixels>) -> isize {
        let (Some(bounds), Some(pane)) = (
            self.bounds,
            self.layout.iter().find(|layout| layout.id == pane),
        ) else {
            return 0;
        };
        let y = f32::from(position.y - bounds.origin.y) / f32::from(self.cell.height).max(1.0)
            - f32::from(pane.top);
        if y < 0.0 {
            -((-y).ceil().min(5.0) as isize)
        } else if y >= f32::from(pane.rows) {
            ((y - f32::from(pane.rows)).floor() + 1.0).min(5.0) as isize
        } else {
            0
        }
    }

    /// Whether text is selected, or a press may be about to select some: a
    /// new size clears it.
    fn selecting(&self) -> bool {
        self.selection
            .as_ref()
            .is_some_and(|selection| selection.dragging || !selection.is_empty())
    }

    /// The size of the session's window, in cells, as its panes cover it.
    fn session_size(&self) -> (u16, u16) {
        self.layout.iter().fold((1, 1), |(cols, rows), pane| {
            (
                cols.max(pane.left.saturating_add(pane.cols)),
                rows.max(pane.top.saturating_add(pane.rows)),
            )
        })
    }

    /// Scale the grid into `bounds`. A live session is about to take its new
    /// size, so all of it shows until then. An ended one never does: its text
    /// stays readable, cut at the right, with its last lines in sight.
    fn fit(&mut self, bounds: Bounds<Pixels>) {
        let (cols, rows) = self.session_size();
        let across =
            f32::from(bounds.size.width) / (f32::from(self.original_cell.width) * f32::from(cols));
        let down = f32::from(bounds.size.height)
            / (f32::from(self.original_cell.height) * f32::from(rows));
        let scale = if self.ended {
            across.clamp(ENDED_SCALE, 1.0)
        } else {
            across.min(down).clamp(0.01, 1.0)
        };
        self.cell = size(
            self.original_cell.width * scale,
            self.original_cell.height * scale,
        );
        self.appearance.font_size = self.original_font_size * scale;
    }

    /// How far up to draw the screen so that its last line of text ends
    /// [`Grid::clear_foot`] above the foot of a view `height` tall: by whole
    /// rows, none while it ends above that, and never past that line. Without
    /// that room only an ended session's can end below the foot.
    fn lift(&mut self, height: Pixels) -> Pixels {
        if self.clear_foot <= px(0.) && !self.ended {
            return px(0.);
        }
        let texted = |screen: &Screen, row: u16| {
            (0..screen.cols()).any(|col| {
                screen
                    .cell(row, col)
                    .is_some_and(|(text, _)| !text.trim().is_empty())
            })
        };
        let rows = *self.text_rows.get_or_insert_with(|| {
            self.layout
                .iter()
                .filter_map(|pane| {
                    let screen = self.screens.get(&pane.id)?;
                    let last = (0..screen.rows()).rev().find(|&row| texted(screen, row))?;
                    Some(f32::from(pane.top) + f32::from(last) + 1.0)
                })
                .fold(0.0, f32::max)
        });
        if rows <= 0.0 {
            return px(0.);
        }
        let cell = f32::from(self.cell.height);
        let over = cell * rows - f32::from(height - self.clear_foot);
        if over <= 0.0 || cell <= 0.0 {
            return px(0.);
        }
        px(((over / cell).ceil() * cell).min(cell * (rows - 1.0)))
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let config = PaintConfig {
            appearance_gen: self.appearance_gen,
            font_size_bits: self.appearance.font_size.to_bits(),
            cell_width_bits: f32::from(self.cell.width).to_bits(),
            batch_ascii: self.batch_ascii,
        };
        if self.paint_cache.config != Some(config) {
            self.paint_cache.panes.clear();
            self.paint_cache.config = Some(config);
        }
        if self.paint_cache.panes.len() > self.screens.len() {
            self.paint_cache.retain_panes(&self.screens);
        }
        let style = PaintStyle {
            appearance: &self.appearance,
            cell: self.cell,
            batch_ascii: self.batch_ascii,
            font: &self.font,
        };
        self.underlined.clear();
        for pane in &self.layout {
            let selection = self
                .selection
                .as_ref()
                .filter(|selection| selection.pane == pane.id && !selection.is_empty());
            let Some(screen) = self.screens.get(&pane.id) else {
                continue;
            };
            let pane_rows = self.paint_cache.panes.entry(pane.id).or_default();
            let row_count = usize::from(screen.rows());
            if pane_rows.len() != row_count {
                pane_rows.resize_with(row_count, || None);
            }
            let origin = bounds.origin
                + point(
                    self.cell.width * f32::from(pane.left),
                    self.cell.height * f32::from(pane.top),
                );
            let cursor = screen.cursor();
            let cols = screen.cols();
            for row in 0..screen.rows() {
                let y = origin.y + self.cell.height * f32::from(row);
                let selected = selection.map_or(0..0, |selection| selection.row_range(screen, row));
                let sel_start = selected.start.min(cols);
                let sel_end = selected.end.min(cols);
                let (selected_start, selected_end) = if sel_start < sel_end {
                    (sel_start, sel_end)
                } else {
                    (0, 0)
                };
                let cursor_col = (cursor.visible && cursor.row == row && cursor.col < cols)
                    .then_some(cursor.col);
                let row_gen = screen.row_generation(row);
                let slot = &mut pane_rows[usize::from(row)];
                if row_gen == 0 {
                    *slot = None;
                    #[cfg(test)]
                    {
                        self.paint_cache.misses += 1;
                    }
                    let bg_runs =
                        style.build_bg_runs(screen, row, cursor_col, selected_start..selected_end);
                    let text_runs = style.build_text_runs(
                        screen,
                        row,
                        cursor_col,
                        selected_start..selected_end,
                        window.text_system(),
                    );
                    style.paint_row_runs(&bg_runs, &text_runs, origin.x, y, window, cx);
                    continue;
                }
                let key = PaintRowKey {
                    row_gen,
                    cursor_col,
                    selected_start,
                    selected_end,
                };
                let hit = slot.as_ref().is_some_and(|entry| entry.key == key);
                if !hit {
                    #[cfg(test)]
                    {
                        self.paint_cache.misses += 1;
                    }
                    let bg_runs =
                        style.build_bg_runs(screen, row, cursor_col, selected_start..selected_end);
                    let text_runs = style.build_text_runs(
                        screen,
                        row,
                        cursor_col,
                        selected_start..selected_end,
                        window.text_system(),
                    );
                    *slot = Some(CachedPaintRow {
                        key,
                        bg_runs,
                        text_runs,
                    });
                } else {
                    #[cfg(test)]
                    {
                        self.paint_cache.hits += 1;
                    }
                }
                if let Some(entry) = slot.as_ref() {
                    style.paint_row_runs(&entry.bg_runs, &entry.text_runs, origin.x, y, window, cx);
                }
            }
            let pointed = self.pointed.as_ref().filter(|(id, _)| *id == pane.id);
            for (row, cols) in pointed.iter().flat_map(|(_, address)| &address.cells) {
                let place = point(
                    self.cell.width * f32::from(cols.start),
                    self.cell.height * f32::from(*row),
                );
                let wide = self.cell.width * f32::from(cols.end - cols.start);
                self.underlined
                    .push(Bounds::new(origin + place, size(wide, self.cell.height)));
                for col in cols.clone() {
                    let Some((_, cell)) = screen.cell(*row, col) else {
                        continue;
                    };
                    let selected =
                        selection.is_some_and(|selection| selection.contains(screen, *row, col));
                    let at_cursor = cursor.visible && (cursor.row, cursor.col) == (*row, col);
                    let foot = point(
                        self.cell.width * f32::from(col),
                        self.cell.height * f32::from(row + 1) - px(1.),
                    );
                    if let Some(line) = style.address_line(cell.style, selected, at_cursor) {
                        window.paint_underline(origin + foot, self.cell.width, &line);
                    }
                }
            }
        }
    }
}

/// Borrowed paint styling for building and drawing cached terminal rows while
/// mutating [`Grid::paint_cache`].
struct PaintStyle<'a> {
    appearance: &'a Appearance,
    cell: Size<Pixels>,
    batch_ascii: bool,
    font: &'a Font,
}

impl PaintStyle<'_> {
    /// Collects each run of cells whose background is not the default.
    fn build_bg_runs(
        &self,
        screen: &Screen,
        row: u16,
        cursor_col: Option<u16>,
        selected: std::ops::Range<u16>,
    ) -> Vec<BgRun> {
        // A block cursor on a wide character covers both of its columns.
        let cursor_cols = match cursor_col.and_then(|col| screen.cell(row, col)) {
            Some((_, cell)) if cell.width == Width::Wide => 2,
            _ => 1,
        };
        let mut runs = Vec::new();
        let mut run: Option<(u16, Hsla)> = None;
        for col in 0..=screen.cols() {
            let background = screen.cell(row, col).and_then(|(_, cell)| {
                let is_cursor =
                    cursor_col.is_some_and(|c| (c..c.saturating_add(cursor_cols)).contains(&col));
                if selected.contains(&col) {
                    Some(self.appearance.selection.into())
                } else if is_cursor {
                    Some(self.appearance.cursor.into())
                } else {
                    self.background(cell.style)
                }
            });
            if run.map(|(_, color)| Some(color)) == Some(background) {
                continue;
            }
            if let Some((start, color)) = run.take() {
                runs.push(BgRun {
                    start_col: start,
                    len: col - start,
                    color,
                });
            }
            run = background.map(|color| (col, color));
        }
        runs
    }

    /// Shapes the row's text runs at their column offsets.
    fn build_text_runs(
        &self,
        screen: &Screen,
        row: u16,
        cursor_col: Option<u16>,
        selected: std::ops::Range<u16>,
        text_system: &gpui::WindowTextSystem,
    ) -> Vec<ShapedRun> {
        let mut runs = Vec::new();
        let mut run = String::new();
        let mut run_start = 0;
        let mut run_style: Option<TextRun> = None;
        // The cell style and selection of the run's last cell: a cell with
        // the same ones joins the run without building its text style.
        let mut run_key = None;
        for col in 0..screen.cols() {
            let Some((raw_text, cell)) = screen.cell(row, col) else {
                break;
            };
            if matches!(cell.width, Width::Spacer | Width::WrapSpacer) {
                continue;
            }
            let undecorated_blank = is_undecorated_blank(raw_text, cell.style);
            if !self.batch_ascii && undecorated_blank {
                continue;
            }
            let is_cursor = cursor_col == Some(col);
            let is_selected = selected.contains(&col);
            let text = if raw_text.is_empty() { " " } else { raw_text };
            let plain = self.batch_ascii
                && cell.width == Width::Narrow
                && matches!(text.as_bytes(), [byte] if byte.is_ascii_graphic() || *byte == b' ');
            if !(plain && !is_cursor) && undecorated_blank {
                self.push_shaped_run(
                    &mut runs,
                    &mut run,
                    run_start,
                    run_style.take(),
                    text_system,
                );
                run_key = None;
                continue;
            }
            let key = (cell.style, is_selected);
            if plain && !is_cursor && run_style.is_some() && run_key == Some(key) {
                run.push_str(text);
                continue;
            }
            let style = self.text_run(cell.style, text, is_selected, is_cursor);
            if plain && !is_cursor && run_style.as_ref() == Some(&style) {
                run.push_str(text);
                run_key = Some(key);
                continue;
            }
            self.push_shaped_run(
                &mut runs,
                &mut run,
                run_start,
                run_style.take(),
                text_system,
            );
            if plain && !is_cursor {
                run.push_str(text);
                run_start = col;
                run_style = Some(style);
                run_key = Some(key);
            } else {
                let mut single = text.to_owned();
                self.push_shaped_run(&mut runs, &mut single, col, Some(style), text_system);
            }
        }
        self.push_shaped_run(&mut runs, &mut run, run_start, run_style, text_system);
        runs
    }

    /// Shapes `text`, which starts at column `col`, appends it to `runs`, and empties it.
    fn push_shaped_run(
        &self,
        runs: &mut Vec<ShapedRun>,
        text: &mut String,
        col: u16,
        style: Option<TextRun>,
        text_system: &gpui::WindowTextSystem,
    ) {
        let Some(mut style) = style else {
            text.clear();
            return;
        };
        // Blanks without decorations draw nothing.
        if style.underline.is_none() && style.strikethrough.is_none() {
            text.truncate(text.trim_end_matches(' ').len());
        }
        if text.is_empty() || style.color.a == 0.0 {
            text.clear();
            return;
        }
        style.len = text.len();
        // Every character advances exactly one cell, whatever the font's own
        // advances are.
        let line = text_system.shape_line(
            SharedString::from(std::mem::take(text)),
            px(self.appearance.font_size),
            &[style],
            Some(self.cell.width),
        );
        runs.push(ShapedRun { col, line });
    }

    fn paint_row_runs(
        &self,
        bg_runs: &[BgRun],
        text_runs: &[ShapedRun],
        x: Pixels,
        y: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) {
        for bg in bg_runs {
            let left = x + self.cell.width * f32::from(bg.start_col);
            let width = self.cell.width * f32::from(bg.len);
            window.paint_quad(fill(
                Bounds::new(point(left, y), size(width, self.cell.height)),
                bg.color,
            ));
        }
        for run in text_runs {
            let origin = point(x + self.cell.width * f32::from(run.col), y);
            let _ = run
                .line
                .paint(origin, self.cell.height, TextAlign::Left, None, window, cx);
        }
    }

    /// The line under a cell of an address, which reads on the cell's ground.
    fn address_line(&self, style: Style, selected: bool, cursor: bool) -> Option<UnderlineStyle> {
        let lined = Style {
            underline: Underline::Single,
            ..style
        };
        self.text_run(lined, "a", selected, cursor).underline
    }

    /// Returns the text style of a cell that shows `text`, with its length
    /// left at zero.
    fn text_run(&self, style: Style, text: &str, selected: bool, cursor: bool) -> TextRun {
        let mut font = self.font.clone();
        if style.attributes.contains(Attributes::BOLD) {
            font.weight = FontWeight::BOLD;
        }
        if style.attributes.contains(Attributes::ITALIC) {
            font.style = FontStyle::Italic;
        }
        let (mut color, ground) = self.colors(style);
        // What covers a cell is the ground of the lines under and through its
        // text; the text itself has a colour of its own there.
        let ground = if selected {
            self.appearance.selection
        } else if cursor {
            self.appearance.cursor
        } else {
            ground
        };
        let dim = style.attributes.contains(Attributes::FAINT);
        if dim {
            color.a *= 0.5;
        }
        if style.attributes.contains(Attributes::INVISIBLE) {
            color.a = 0.0;
        } else if !readable::is_drawing(text) {
            let least = if dim { readable::DIM } else { readable::TEXT };
            color = readable::readable(color, ground, least);
        }
        let color = Hsla::from(color);
        let underline = (style.underline != Underline::None).then_some(UnderlineStyle {
            thickness: px(1.0),
            color: Some(color),
            wavy: style.underline == Underline::Curly,
        });
        let strikethrough = style
            .attributes
            .contains(Attributes::STRIKETHROUGH)
            .then_some(StrikethroughStyle {
                thickness: px(1.0),
                color: Some(color),
            });
        let color = if selected {
            self.appearance.selection_text.into()
        } else if cursor {
            self.appearance.background.into()
        } else {
            color
        };
        TextRun {
            len: 0,
            font,
            color,
            background_color: None,
            underline,
            strikethrough,
        }
    }

    /// Returns the colour a program chose for a cell's text, and the colour
    /// of the ground it is on.
    fn colors(&self, style: Style) -> (Rgba, Rgba) {
        let appearance = &self.appearance;
        let foreground = self
            .color(style.foreground)
            .unwrap_or(appearance.foreground);
        let background = self
            .color(style.background)
            .unwrap_or(appearance.background);
        if style.attributes.contains(Attributes::INVERSE) {
            (background, foreground)
        } else {
            (foreground, background)
        }
    }

    /// The background of [`Self::colors`], or `None` for the default one,
    /// which most cells have and nothing paints.
    fn background(&self, style: Style) -> Option<Hsla> {
        if style.attributes.contains(Attributes::INVERSE) {
            let foreground = self
                .color(style.foreground)
                .unwrap_or(self.appearance.foreground);
            Some(foreground.into())
        } else {
            self.color(style.background).map(Into::into)
        }
    }

    /// Returns a colour, or `None` for the default colour.
    fn color(&self, color: Color) -> Option<Rgba> {
        match color {
            Color::Default => None,
            Color::Palette(index) => Some(palette(&self.appearance.palette, index)),
            Color::Rgb(r, g, b) => Some(rgb(r, g, b)),
        }
    }
}

/// Whether a single-cell draw of `raw_text` with `style` paints nothing:
/// empty cells and single ASCII spaces without underline or strikethrough
/// trim to empty in [`Grid::paint_run`].
fn is_undecorated_blank(raw_text: &str, style: Style) -> bool {
    (raw_text.is_empty() || raw_text == " ")
        && style.underline == Underline::None
        && !style.attributes.contains(Attributes::STRIKETHROUGH)
}

/// Returns entry `index` of the 256-colour palette.
fn palette(base: &[Rgba; 16], index: u8) -> Rgba {
    match index {
        0..16 => base[usize::from(index)],
        16..232 => {
            let level = |value: u8| if value == 0 { 0 } else { 55 + 40 * value };
            let cube = index - 16;
            rgb(level(cube / 36), level(cube / 6 % 6), level(cube % 6))
        }
        232.. => {
            let grey = 8 + 10 * (index - 232);
            rgb(grey, grey, grey)
        }
    }
}

fn rgb(r: u8, g: u8, b: u8) -> Rgba {
    Rgba {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: 1.0,
    }
}

/// Translate platform input without exposing GPUI types to the terminal worker.
fn input_key(key: &Keystroke, repeat: bool) -> Option<Input> {
    if key.modifiers.platform {
        return None;
    }
    Some(Input::Key(KeyPress {
        key: key.key.clone(),
        text: key.key_char.clone(),
        shift: key.modifiers.shift,
        control: key.modifiers.control,
        alt: key.modifiers.alt,
        repeat,
    }))
}

#[cfg(all(test, not(feature = "skip-shell-tests")))]
mod tests {
    use super::*;

    #[test]
    fn closing_input_queue_delivers_mouse_release_before_shutdown() {
        use agent_interface_test_support::TmuxServer;
        use std::time::{Duration, Instant};
        let server = TmuxServer::start().unwrap();
        let session = TmuxServer::SESSION;
        server.run(&["respawn-pane", "-k", "-t", session, "sh", "-c",
            "stty raw -echo; printf '\\033[?1000h\\033[?1006hready'; mouse=$(dd bs=1 count=18 2>/dev/null | od -An -tx1 | tr -d '[:space:]'); printf '\\r\\nmouse:%s' \"$mouse\"; exec cat"
        ]).unwrap();
        let fields = server
            .run(&[
                "display-message",
                "-p",
                "-t",
                session,
                "#{window_id} #{window_layout} #{window_visible_layout} #{window_raw_flags}",
            ])
            .unwrap();
        let layout =
            agent_interface_tmux::layout::parse(format!("%layout-change {fields}").as_bytes())
                .unwrap();
        let client = server
            .control(&[
                "attach-session",
                "-f",
                "no-output,ignore-size,new-layouts",
                "-t",
                session,
            ])
            .unwrap();
        let panes =
            Arc::new(Panes::start(client, &server.socket().unwrap(), &layout, 100, || {}).unwrap());
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if panes.take_update().is_some_and(|update| {
                update
                    .screens
                    .iter()
                    .any(|(_, screen)| screen.mouse_input())
            }) {
                break;
            }
            assert!(Instant::now() < deadline, "mouse mode was not observed");
            std::thread::sleep(Duration::from_millis(5));
        }
        let pointer = Pointer {
            x: 2.5,
            y: 3.5,
            cols: layout.panes[0].cols,
            rows: layout.panes[0].rows,
            cell_width: 8,
            cell_height: 16,
            ..Default::default()
        };
        let mut queue = input_queue(Arc::clone(&panes), |_| {});
        for action in [
            MouseAction::Press(Button::Left),
            MouseAction::Release(Button::Left),
        ] {
            queue
                .try_send((layout.panes[0].id, Input::Mouse(pointer, action)))
                .unwrap();
        }
        queue.sender.take();
        queue.sender.take(); // Repeated retries must keep the pending drain.
        assert!(queue.drained.is_some());
        for input in [
            Input::Key(KeyPress {
                key: "x".into(),
                ..Default::default()
            }),
            Input::Paste("text or dropped path".into()),
            Input::Wheel(pointer, 1),
            Input::Mouse(pointer, MouseAction::Press(Button::Left)),
            Input::Mouse(pointer, MouseAction::Move(None)),
        ] {
            assert!(queue.try_send((layout.panes[0].id, input)).is_err());
        }
        queue
            .close()
            .unwrap()
            .recv_timeout(Duration::from_secs(1))
            .unwrap();
        panes.shutdown();
        loop {
            let captured = server.run(&["capture-pane", "-p", "-t", session]).unwrap();
            if captured.contains("mouse:1b5b3c303b333b344d1b5b3c303b333b346d") {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "mouse release was lost: {captured}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn input_byte_budget_includes_inflight_work_and_rolls_back_failed_sends() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let queue = InputQueue {
            sender: Some(sender),
            drained: None,
            budget: Arc::new(InputBudget::default()),
            unanswered: Default::default(),
            awaited: Default::default(),
        };
        let pane = PaneId(1);
        for _ in 0..2 {
            queue
                .try_send((pane, Input::Paste("x".repeat(OVERSIZED_PASTE_THRESHOLD))))
                .unwrap();
        }
        let inflight = receiver.recv().unwrap();
        assert!(queue.try_send((pane, Input::Paste("x".into()))).is_err());
        queue
            .try_send((
                pane,
                Input::Mouse(Pointer::default(), MouseAction::Release(Button::Left)),
            ))
            .unwrap();
        assert_eq!(queue.budget.lock().count, 3);
        // An encoding request can outlive its caller's timeout. Its payload
        // must remain charged until that worker releases its shared reservation.
        let encoding_reservation = Arc::clone(&inflight.2);
        drop(inflight);
        assert!(queue.try_send((pane, Input::Paste("x".into()))).is_err());
        drop(encoding_reservation);
        queue.try_send((pane, Input::Paste("x".into()))).unwrap();
        drop(receiver);
        assert_eq!(queue.budget.lock().bytes, 0);
        assert!(queue.try_send((pane, Input::Paste("x".into()))).is_err());
        assert_eq!(queue.budget.lock().bytes, 0);
        assert_eq!(queue.budget.lock().count, 0);
    }

    #[test]
    fn oversized_paste_slot_admits_8_mib_and_larger_beside_keys_in_fifo_order() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let queue = InputQueue {
            sender: Some(sender),
            drained: None,
            budget: Arc::new(InputBudget::default()),
            unanswered: Default::default(),
            awaited: Default::default(),
        };
        let pane = PaneId(1);
        let key = |ch: &str| {
            Input::Key(KeyPress {
                key: ch.into(),
                text: Some(ch.into()),
                ..Default::default()
            })
        };

        // Preceding key + exact 8 MiB paste + following key all fit in FIFO order.
        queue.try_send((pane, key("a"))).unwrap();
        queue
            .try_send((pane, Input::Paste("p".repeat(INPUT_BYTES))))
            .unwrap();
        queue.try_send((pane, key("b"))).unwrap();
        assert!(
            queue
                .try_send((
                    pane,
                    Input::Place("q".repeat(OVERSIZED_PASTE_THRESHOLD + 1))
                ))
                .is_err()
        );

        let first = receiver.recv().unwrap();
        assert!(matches!(&first.1, Input::Key(KeyPress { key, .. }) if key == "a"));
        let large = receiver.recv().unwrap();
        assert!(matches!(&large.1, Input::Paste(text) if text.len() == INPUT_BYTES));
        let inflight_large = Arc::clone(&large.2);
        drop(large);
        assert!(
            queue
                .try_send((pane, Input::Paste("z".repeat(INPUT_BYTES + 4096))))
                .is_err()
        );
        let after = receiver.recv().unwrap();
        assert!(matches!(&after.1, Input::Key(KeyPress { key, .. }) if key == "b"));

        // Releasing the oversized reservation admits a >8 MiB paste.
        drop((first, after, inflight_large));
        queue
            .try_send((pane, Input::Paste("z".repeat(INPUT_BYTES + 4096))))
            .unwrap();
        let over_8m = receiver.recv().unwrap();
        assert!(matches!(&over_8m.1, Input::Paste(text) if text.len() == INPUT_BYTES + 4096));
        drop(over_8m);

        // 64-item saturation blocks oversized paste while keeping release slot 65.
        for _ in 0..64 {
            queue.try_send((pane, key("k"))).unwrap();
        }
        assert!(
            queue
                .try_send((pane, Input::Paste("z".repeat(INPUT_BYTES + 1))))
                .is_err()
        );
        queue
            .try_send((
                pane,
                Input::Mouse(Pointer::default(), MouseAction::Release(Button::Left)),
            ))
            .unwrap();

        drop(receiver);
        assert!(
            queue
                .try_send((pane, Input::Paste("z".repeat(INPUT_BYTES + 1))))
                .is_err()
        );
        assert!(!queue.budget.lock().oversized);
    }

    #[test]
    fn scrolls_leave_room_for_a_key_a_click_and_a_paste() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let queue = InputQueue {
            sender: Some(sender),
            drained: None,
            budget: Arc::new(InputBudget::default()),
            unanswered: Default::default(),
            awaited: Default::default(),
        };
        let pane = PaneId(1);
        let scroll = |turn: usize| {
            let input = if turn.is_multiple_of(2) {
                Input::Wheel(Pointer::default(), -1)
            } else {
                Input::Scroll(Scroll::Lines(-1))
            };
            queue.try_send((pane, input))
        };
        let taken = (0..64).filter(|turn| scroll(*turn).is_ok()).count();
        for input in [
            Input::Key(KeyPress {
                key: "a".into(),
                ..Default::default()
            }),
            Input::Mouse(Pointer::default(), MouseAction::Press(Button::Left)),
            Input::Paste("text".into()),
        ] {
            let said = format!("no room behind {taken} scrolls for {input:?}");
            queue.try_send((pane, input)).expect(&said);
        }
        assert_eq!(taken, 32);
        // One that was applied makes room for one more.
        drop(receiver.recv().unwrap());
        assert!(scroll(0).is_ok());
        assert!(scroll(1).is_err());
    }

    #[test]
    fn keys_become_the_bytes_a_terminal_sends() {
        let key = |text: &str| Keystroke::parse(text).unwrap();
        let typed = |text: &str, char: &str| Keystroke {
            key_char: Some(char.to_owned()),
            ..key(text)
        };
        let mut terminal = agent_interface_term::Terminal::new(80, 24, 0).unwrap();
        let mut encode_key = |key: &Keystroke| {
            input_key(key, false)
                .map(|input| terminal.encode_input(&input).unwrap())
                .unwrap_or_default()
        };
        assert_eq!(encode_key(&typed("a", "a")), b"a");
        assert_eq!(encode_key(&typed("shift-a", "A")), b"A");
        assert_eq!(encode_key(&key("enter")), b"\r");
        assert_eq!(encode_key(&key("ctrl-c")), b"\x03");
        assert_eq!(encode_key(&key("cmd-q")), b"");
    }

    mod gpui_tests {
        use std::{
            io,
            ops::Range,
            path::PathBuf,
            sync::{
                Arc, Condvar, Mutex,
                atomic::{AtomicBool, AtomicUsize, Ordering},
            },
            time::{Duration, Instant},
        };

        use gpui::{ClipboardItem, ExternalPaths, Modifiers, MouseButton, TestAppContext};

        use super::*;

        /// What the test session answers to a note of several lines.
        const NOTE_REFUSED: &str = crate::panes::NOTE_WOULD_RUN;
        /// And to such a paste, as before it knows whether the program takes it.
        const PASTE_REFUSED: &str = crate::panes::PASTE_REFUSALS[0];

        struct TestBackend {
            pending: Mutex<Option<Update>>,
            sent: Mutex<Vec<(PaneId, Input)>>,
            sent_cv: Condvar,
            /// The kind of error the next input waits for before it is refused.
            refuses: Mutex<Option<std::sync::mpsc::Receiver<io::ErrorKind>>>,
            visible: Mutex<Vec<bool>>,
            sizes: Mutex<Vec<(u16, u16)>>,
            ignore_size_calls: AtomicUsize,
            closed: AtomicBool,
            finished: AtomicBool,
            failure: Mutex<Option<String>>,
            /// The rows that a read of the history answers, whichever it asks for.
            rows: Mutex<Option<Screen>>,
        }

        impl TestBackend {
            fn with_text(pane: PaneId, text: &[u8]) -> Arc<Self> {
                let mut term = agent_interface_term::Terminal::new(40, 10, 0).unwrap();
                term.write(text);
                let mut screen = Screen::default();
                term.read_screen(&mut screen).unwrap();
                let layout = vec![PaneLayout {
                    id: pane,
                    left: 0,
                    top: 0,
                    cols: 40,
                    rows: 10,
                }];
                Arc::new(Self {
                    pending: Mutex::new(Some(Update {
                        layout,
                        screens: vec![(pane, screen)],
                    })),
                    sent: Mutex::new(Vec::new()),
                    sent_cv: Condvar::new(),
                    refuses: Mutex::new(None),
                    visible: Mutex::new(Vec::new()),
                    sizes: Mutex::new(Vec::new()),
                    ignore_size_calls: AtomicUsize::new(0),
                    closed: AtomicBool::new(false),
                    finished: AtomicBool::new(false),
                    failure: Mutex::new(None),
                    rows: Mutex::new(None),
                })
            }

            /// Refuse the next input at once, but not what is queued behind it:
            /// after the answer, a test could not tell when that is over.
            fn refuse_next(&self) {
                let (release, released) = std::sync::mpsc::channel();
                release.send(io::ErrorKind::Other).unwrap();
                *self.refuses.lock().unwrap() = Some(released);
            }

            fn wait_sent(&self, count: usize) -> Vec<(PaneId, Input)> {
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut guard = self.sent.lock().unwrap();
                while guard.len() < count {
                    let remaining = deadline
                        .checked_duration_since(Instant::now())
                        .expect("timed out waiting for TerminalView input delivery");
                    let (next, _) = self.sent_cv.wait_timeout(guard, remaining).unwrap();
                    guard = next;
                }
                guard.clone()
            }
        }

        impl Backend for TestBackend {
            fn set_visible(&self, visible: bool) {
                self.visible.lock().unwrap().push(visible);
            }

            fn take_update(&self) -> Option<Update> {
                self.pending.lock().unwrap().take()
            }

            fn recycle(&self, _screens: Vec<Screen>) {}

            fn send_reserved_input(
                &self,
                pane: PaneId,
                input: Input,
                _reservation: Option<Arc<InputReservation>>,
            ) -> io::Result<()> {
                if let Some(released) = self.refuses.lock().unwrap().take() {
                    let kind = released.recv().unwrap_or(io::ErrorKind::NotConnected);
                    return Err(io::Error::new(kind, remote::NOT_SENT));
                }
                let mut guard = self.sent.lock().unwrap();
                // As by a program without bracketed paste.
                if matches!(&input, Input::Place(text) if text.contains('\n')) {
                    return Err(io::Error::other(NOTE_REFUSED));
                }
                if matches!(&input, Input::Paste(text) if text.contains('\n')) {
                    return Err(io::Error::other(PASTE_REFUSED));
                }
                guard.push((pane, input));
                self.sent_cv.notify_all();
                Ok(())
            }

            fn read_rows(&self, _pane: PaneId, _rows: Range<usize>) -> io::Result<Screen> {
                Ok(self.rows.lock().unwrap().clone().unwrap_or_default())
            }

            fn set_size(&self, cols: u16, rows: u16) -> io::Result<()> {
                self.sizes.lock().unwrap().push((cols, rows));
                Ok(())
            }

            fn set_colors(&self, _foreground: Rgba, _background: Rgba) {}

            fn ignore_size(&self) -> io::Result<()> {
                self.ignore_size_calls.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }

            fn failure(&self) -> Option<String> {
                self.failure.lock().unwrap().clone()
            }

            fn is_finished(&self) -> bool {
                self.finished.load(Ordering::Acquire)
            }

            fn closed(&self) -> bool {
                self.closed.load(Ordering::Acquire)
            }

            fn take_windows_changed(&self) -> bool {
                false
            }

            fn shutdown(&self) {}
        }

        fn test_appearance() -> Appearance {
            let fg = Rgba {
                r: 0.9,
                g: 0.9,
                b: 0.9,
                a: 1.0,
            };
            let bg = Rgba {
                r: 0.1,
                g: 0.1,
                b: 0.1,
                a: 1.0,
            };
            Appearance {
                font_family: "Menlo".into(),
                font_size: 13.0,
                foreground: fg,
                background: bg,
                cursor: fg,
                selection: fg,
                selection_text: bg,
                palette: [fg; 16],
            }
        }

        fn mount_terminal(
            backend: Arc<TestBackend>,
            cx: &mut TestAppContext,
        ) -> (gpui::Entity<TerminalView>, &mut gpui::VisualTestContext) {
            let (view, _, vcx) = mount_woken_terminal(backend, cx);
            (view, vcx)
        }

        /// With what its session wakes it by.
        fn mount_woken_terminal(
            backend: Arc<TestBackend>,
            cx: &mut TestAppContext,
        ) -> (
            gpui::Entity<TerminalView>,
            futures::channel::mpsc::UnboundedSender<()>,
            &mut gpui::VisualTestContext,
        ) {
            // TerminalView spawns an input_queue OS thread that reports errors
            // back to a GPUI mpsc receiver.
            crate::desktop::tests::allow_external_wakes(cx);
            let pane = PaneId(1);
            let layout = vec![PaneLayout {
                id: pane,
                left: 0,
                top: 0,
                cols: 40,
                rows: 10,
            }];
            let (wake, wake_rx) = futures::channel::mpsc::unbounded();
            let (view, vcx) = cx.add_window_view(move |_, cx| {
                TerminalView::embedded(backend, layout, pane, test_appearance(), wake_rx, cx)
            });
            vcx.refresh().unwrap();
            vcx.run_until_parked();
            (view, wake, vcx)
        }

        #[gpui::test]
        fn a_view_takes_the_keys_only_once_its_first_screen_arrives(cx: &mut TestAppContext) {
            crate::desktop::tests::allow_external_wakes(cx);
            let pane = PaneId(1);
            let backend = TestBackend::with_text(pane, b"$ ");
            let first = backend.take_update().unwrap();
            let layout = first.layout.clone();
            let (wake, woken) = futures::channel::mpsc::unbounded();
            let panes = Arc::clone(&backend);
            let (view, vcx) = cx.add_window_view(move |_, cx| {
                TerminalView::embedded(panes, layout, pane, test_appearance(), woken, cx)
            });
            let arrived = std::rc::Rc::new(std::cell::Cell::new(0));
            let counted = arrived.clone();
            let _events = vcx.update(|_, cx| {
                cx.subscribe(&view, move |_, _: &FirstScreen, _| {
                    counted.set(counted.get() + 1)
                })
            });
            wake.unbounded_send(()).unwrap();
            vcx.run_until_parked();
            assert_eq!(arrived.get(), 0);
            assert!(!view.update_in(vcx, |view, window, cx| view.focus_terminal(window, cx)));

            *backend.pending.lock().unwrap() = Some(first);
            for _ in 0..2 {
                wake.unbounded_send(()).unwrap();
                vcx.run_until_parked();
            }
            assert_eq!(arrived.get(), 1);
            assert!(view.update_in(vcx, |view, window, cx| view.focus_terminal(window, cx)));
            vcx.refresh().unwrap();
            vcx.simulate_keystrokes("up");
            assert_eq!(backend.wait_sent(1)[0].0, pane);
        }

        #[gpui::test]
        fn a_view_keeps_the_lost_ones_screen_until_its_own_first_one(cx: &mut TestAppContext) {
            let pane = PaneId(1);
            let (lost, vcx) = mount_terminal(TestBackend::with_text(pane, b"old text"), cx);
            let backend = TestBackend::with_text(pane, b"new text");
            let own = backend.take_update().unwrap();
            let (wake, woken) = futures::channel::mpsc::unbounded();
            let panes = Arc::clone(&backend);
            // The size a stream opens with is not the last screen's.
            let opened = vec![PaneLayout {
                id: pane,
                left: 0,
                top: 0,
                cols: 80,
                rows: 24,
            }];
            let view = vcx.update(|_, cx| {
                cx.new(|cx| {
                    let mut view =
                        TerminalView::embedded(panes, opened, pane, test_appearance(), woken, cx);
                    view.keep_last_screen(lost.read(cx));
                    view
                })
            });
            let arrived = std::rc::Rc::new(std::cell::Cell::new(0));
            let counted = arrived.clone();
            let _events = vcx.update(|_, cx| {
                cx.subscribe(&view, move |_, _: &FirstScreen, _| {
                    counted.set(counted.get() + 1)
                })
            });
            view.update(vcx, |view, _| {
                let mut grid = view.grid.borrow_mut();
                assert_eq!((grid.layout[0].cols, grid.layout[0].rows), (40, 10));
                let selection = Selection::new(pane, &grid.screens[&pane], 0, 0, 2);
                grid.selection = Some(selection);
            });
            wake.unbounded_send(()).unwrap();
            vcx.run_until_parked();
            assert_eq!(arrived.get(), 0, "the last screen is not its first");
            assert!(view.read_with(vcx, |view, _| view.screen_text().contains("old text")));

            *backend.pending.lock().unwrap() = Some(own);
            for _ in 0..2 {
                wake.unbounded_send(()).unwrap();
                vcx.run_until_parked();
            }
            assert_eq!(arrived.get(), 1);
            view.read_with(vcx, |view, _| {
                assert!(view.screen_text().contains("new text"));
                // The same rows, by number, now hold another session's text.
                assert!(view.grid.borrow().selection.is_none());
            });
        }

        #[gpui::test]
        fn paste_shortcut_and_arrow_key_dispatch_to_focused_pane(cx: &mut TestAppContext) {
            let backend = TestBackend::with_text(PaneId(1), b"hello world");
            let (view, vcx) = mount_terminal(Arc::clone(&backend), cx);
            vcx.write_to_clipboard(ClipboardItem::new_string("pasted text".into()));

            view.update_in(vcx, |term, window, cx| {
                term.focus_terminal(window, cx);
            });
            vcx.refresh().unwrap();

            vcx.simulate_keystrokes("up");
            let paste_chord = if cfg!(target_os = "macos") {
                "cmd-v"
            } else {
                "ctrl-shift-v"
            };
            vcx.simulate_keystrokes(paste_chord);

            let sent = backend.wait_sent(2);
            assert_eq!(sent[0].0, PaneId(1));
            assert!(matches!(
                &sent[0].1,
                Input::Key(KeyPress { key, control: false, .. }) if key == "up"
            ));
            assert_eq!(sent[1].0, PaneId(1));
            assert!(matches!(&sent[1].1, Input::Paste(text) if text == "pasted text"));

            // Omarchy's universal paste arrives as Shift+Insert.
            if !cfg!(target_os = "macos") {
                vcx.simulate_keystrokes("shift-insert");
                let sent = backend.wait_sent(3);
                assert!(matches!(&sent[2].1, Input::Paste(text) if text == "pasted text"));
            }
        }

        /// The repaint that a key waited for in vain may be over by the time the
        /// next one is handed on, so the session alone cannot refuse that. Nor
        /// may it go out if the person has gone to another tab meanwhile.
        #[gpui::test]
        fn what_waits_behind_a_refused_key_is_refused_with_it(cx: &mut TestAppContext) {
            let outcome = [false, true].map(|hidden| {
                let backend = TestBackend::with_text(PaneId(1), b"$ ");
                let (release, released) = std::sync::mpsc::channel();
                *backend.refuses.lock().unwrap() = Some(released);
                let (view, vcx) = mount_terminal(Arc::clone(&backend), cx);
                assert!(view.update_in(vcx, |view, window, cx| view.focus_terminal(window, cx)));
                vcx.refresh().unwrap();
                vcx.simulate_keystrokes("a b enter");
                if hidden {
                    view.update(vcx, |view, cx| view.hide(cx));
                }
                release.send(io::ErrorKind::NotConnected).unwrap();
                let deadline = Instant::now() + Duration::from_secs(5);
                while !view.read_with(vcx, |view, _| view.input_answered()) {
                    assert!(Instant::now() < deadline, "the input was not answered");
                    std::thread::sleep(Duration::from_millis(1));
                    vcx.run_until_parked();
                }
                let sent = backend.sent.lock().unwrap().len();
                let message = view.read_with(vcx, |view, _| view.message());
                // What is typed later is taken again, once the queue has let
                // go of the refused key: until then it looks for more behind it.
                while view.read_with(vcx, |view, _| view.input_queue.budget.lock().count > 0) {
                    assert!(Instant::now() < deadline, "the queue is still refusing");
                    std::thread::sleep(Duration::from_millis(1));
                }
                view.update(vcx, |view, cx| view.show(cx));
                vcx.simulate_keystrokes("c");
                backend.wait_sent(1);
                (sent, message)
            });
            let refused = (0, Some(remote::NOT_SENT.to_owned()));
            assert_eq!(
                outcome,
                [refused.clone(), refused],
                "shown, then hidden: the rest of a line went out without its beginning"
            );
        }

        #[gpui::test]
        fn a_scroll_that_is_not_taken_leaves_what_is_said_of_typed_input(cx: &mut TestAppContext) {
            let (view, vcx) = mount_terminal(TestBackend::with_text(PaneId(1), b"$ "), cx);
            let focus = |vcx: &mut gpui::VisualTestContext| {
                assert!(view.update_in(vcx, |view, window, cx| view.focus_terminal(window, cx)));
                vcx.refresh().unwrap();
            };
            let message = |vcx: &mut gpui::VisualTestContext| {
                view.read_with(vcx, |view, _| view.message())
                    .unwrap_or_default()
            };
            focus(vcx);
            // As while its agent's terminal is opened again.
            view.update(vcx, |view, _| view.suspend_input());
            vcx.simulate_keystrokes("a");
            let said = until_clicked(remote::NOT_SENT);
            assert_eq!(message(vcx), said);

            let (bounds, cell) = view
                .read_with(vcx, |view, _| view.grid_bounds_and_cell())
                .unwrap();
            vcx.simulate_event(gpui::ScrollWheelEvent {
                position: bounds.origin + point(cell.width * 1.5, cell.height * 1.5),
                delta: gpui::ScrollDelta::Lines(point(0., 3.)),
                modifiers: Modifiers::none(),
                touch_phase: gpui::TouchPhase::Moved,
            });
            assert_eq!(message(vcx), said);
            // With the keys back in it, Page Up is a scroll too.
            focus(vcx);
            vcx.simulate_keystrokes("shift-pageup");
            assert_eq!(message(vcx), said);
            // A key says that it was lost.
            vcx.simulate_keystrokes("b");
            assert!(message(vcx).starts_with("Input was not sent"));
        }

        /// What is typed over the lost view's screen may be the rest of a line
        /// whose beginning was refused.
        #[gpui::test]
        fn nothing_typed_after_a_refused_key_goes_out_before_the_new_screen(
            cx: &mut TestAppContext,
        ) {
            let pane = PaneId(1);
            let (lost, vcx) = mount_terminal(TestBackend::with_text(pane, b"old text"), cx);
            let backend = TestBackend::with_text(pane, b"new text");
            let own = backend.take_update().unwrap();
            let (next, vcx) = mount_terminal(Arc::clone(&backend), vcx);
            lost.update(vcx, |lost, _| {
                lost.input_error = Some(remote::NOT_SENT.into());
            });
            next.update(vcx, |next, cx| {
                next.keep_last_screen(lost.read(cx));
                next.replace(lost.read(cx));
                // As after a click.
                next.typed_lost = None;
            });
            assert!(next.update_in(vcx, |next, window, cx| next.focus_terminal(window, cx)));
            vcx.refresh().unwrap();

            vcx.simulate_keystrokes("b enter");
            next.update(vcx, |next, cx| {
                next.paste_clipboard(pane, ClipboardItem::new_string("text".into()), cx);
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            while !next.read_with(vcx, |next, _| next.input_answered()) {
                assert!(Instant::now() < deadline, "the input was not answered");
                std::thread::sleep(Duration::from_millis(1));
                vcx.run_until_parked();
            }
            let sent = backend.sent.lock().unwrap().len();
            assert_eq!(sent, 0, "typed input went out before the new screen");
            let message = next.read_with(vcx, |next, _| next.message());
            assert_eq!(message, Some(until_clicked(remote::NOT_SENT)));

            *backend.pending.lock().unwrap() = Some(own);
            // Drawn as this update ends. After a refresh alone it would be
            // drawn only with the key.
            next.update(vcx, |_, cx| cx.notify());
            assert!(
                next.read_with(vcx, |next, _| next.has_own_screen()),
                "the new screen was not drawn before the key"
            );
            vcx.simulate_keystrokes("c");
            let sent = backend.wait_sent(1);
            assert!(matches!(
                &sent[..],
                [(_, Input::Key(KeyPress { key, .. }))] if key == "c"
            ));
        }

        /// A key that found the queue full is missing for the program also once
        /// all the others have arrived, and in the pane's next view.
        #[gpui::test]
        fn a_key_the_full_queue_refused_is_said_by_the_next_view(cx: &mut TestAppContext) {
            let pane = PaneId(1);
            let session = TestBackend::with_text(pane, b"$ ");
            let (lost, vcx) = mount_terminal(Arc::clone(&session), cx);
            assert!(lost.update_in(vcx, |lost, window, cx| lost.focus_terminal(window, cx)));
            vcx.refresh().unwrap();
            // The session takes nothing while this is held.
            let stalled = session.sent.lock().unwrap();
            vcx.simulate_keystrokes(&["a"; INPUT_SLOTS + 1].join(" "));
            drop(stalled);
            let deadline = Instant::now() + Duration::from_secs(5);
            while !lost.read_with(vcx, |lost, _| lost.input_answered()) {
                assert!(Instant::now() < deadline, "the input was not answered");
                std::thread::sleep(Duration::from_millis(1));
                vcx.run_until_parked();
            }
            assert_eq!(session.sent.lock().unwrap().len(), INPUT_SLOTS);
            let said = lost.read_with(vcx, |lost, _| lost.message());
            assert_eq!(said, Some(until_clicked(NOT_TAKEN)));

            let (next, vcx) = mount_terminal(TestBackend::with_text(pane, b"$ "), vcx);
            next.update(vcx, |next, cx| next.replace(lost.read(cx)));
            // Its own queue is not the one that was full.
            let said = next.read_with(vcx, |next, _| next.message());
            assert_eq!(said, Some(until_clicked(remote::NOT_SENT)));
        }

        /// Nor does the program get the rest of the line, if that key was the
        /// last one typed: all before it arrived, so no answer tells of it.
        #[gpui::test]
        fn a_key_the_full_queue_refused_holds_back_the_rest_of_its_line(cx: &mut TestAppContext) {
            let pane = PaneId(1);
            let mut after = Vec::new();
            for (waits, then) in [(false, ""), (false, "click"), (true, ""), (false, "c")] {
                let (first, vcx) = mount_terminal(TestBackend::with_text(pane, b"$ "), cx);
                let session = TestBackend::with_text(pane, b"$ ");
                let own = waits.then(|| session.take_update().unwrap());
                let (lost, wake, vcx) = mount_woken_terminal(Arc::clone(&session), vcx);
                if waits {
                    lost.update(vcx, |lost, cx| lost.keep_last_screen(first.read(cx)));
                }
                assert!(lost.update_in(vcx, |lost, window, cx| lost.focus_terminal(window, cx)));
                vcx.refresh().unwrap();
                // The session takes nothing while this is held.
                let stalled = session.sent.lock().unwrap();
                vcx.simulate_keystrokes(&["a"; INPUT_SLOTS + 1].join(" "));
                if let Some(own) = own {
                    *session.pending.lock().unwrap() = Some(own);
                    wake.unbounded_send(()).unwrap();
                    vcx.run_until_parked();
                }
                drop(stalled);
                wait_answered(&lost, vcx);
                assert_eq!(session.sent.lock().unwrap().len(), INPUT_SLOTS);
                assert!(lost.read_with(vcx, |lost, _| lost.has_own_screen()));
                let said = lost.read_with(vcx, |lost, _| lost.message());
                assert_eq!(said, Some(until_clicked(NOT_TAKEN)));

                match then {
                    "" => {}
                    "click" => assert_eq!(click_inside(&lost, vcx), None),
                    key => {
                        vcx.simulate_keystrokes(key);
                        wait_answered(&lost, vcx);
                        assert_eq!(session.sent.lock().unwrap().len(), INPUT_SLOTS + 1);
                    }
                }
                after.push(sent_before_the_new_screen(&lost, vcx));
            }
            assert_eq!(
                after,
                [0, 0, 0, 2],
                "sent before the new screen: after the refused key, after a click behind it, \
                 with a first screen behind it, after a key that was taken"
            );
        }

        /// Nor does the key after it change what is said, of files or of why.
        #[gpui::test]
        fn a_key_behind_the_one_the_full_queue_refused_leaves_what_is_said(
            cx: &mut TestAppContext,
        ) {
            let pane = PaneId(1);
            let (lost, vcx) = mount_terminal(TestBackend::with_text(pane, b"$ "), cx);
            let session = TestBackend::with_text(pane, b"$ ");
            session.take_update();
            let (view, vcx) = mount_terminal(Arc::clone(&session), vcx);
            view.update(vcx, |view, cx| view.keep_last_screen(lost.read(cx)));
            assert!(view.update_in(vcx, |view, window, cx| view.focus_terminal(window, cx)));
            vcx.refresh().unwrap();
            // The session takes nothing while this is held.
            let stalled = session.sent.lock().unwrap();
            vcx.simulate_keystrokes(&["a"; INPUT_SLOTS + 1].join(" "));
            // As a transfer says whose paths found the queue full too.
            view.update(vcx, |view, _| {
                view.input_rejection = Some(until_clicked("No paths were pasted."));
            });
            let said = until_clicked(&format!("{NOT_TAKEN} No paths were pasted."));
            let before = view.read_with(vcx, |view, _| view.message());
            assert_eq!(before.as_ref(), Some(&said), "before the next key");
            drop(stalled);
            wait_answered(&view, vcx);
            // There is room for it now: it is held back.
            vcx.simulate_keystrokes("b");
            wait_answered(&view, vcx);
            let after = view.read_with(vcx, |view, _| view.message());
            let sent = session.sent.lock().unwrap().len();
            assert_eq!(
                (after, sent),
                (Some(said), INPUT_SLOTS),
                "after the next key"
            );
        }

        /// Nor if that key came before the first screen of a view that shows
        /// none, as after its agent restarted into another program.
        #[gpui::test]
        fn a_key_before_the_first_screen_holds_back_the_rest_of_its_line(cx: &mut TestAppContext) {
            let pane = PaneId(1);
            let mut after = Vec::new();
            for then in ["", "c"] {
                let (exited, vcx) = mount_terminal(TestBackend::with_text(pane, b"old text"), cx);
                let session = TestBackend::with_text(pane, b"$ ");
                let own = session.take_update();
                let (lost, wake, vcx) = mount_woken_terminal(Arc::clone(&session), vcx);
                lost.update_in(vcx, |lost, window, cx| {
                    lost.replace(exited.read(cx));
                    window.focus(&lost.focus, cx);
                });
                vcx.refresh().unwrap();
                assert!(!lost.read_with(vcx, |lost, _| lost.has_screen()));
                vcx.simulate_keystrokes("a");
                let said = lost.read_with(vcx, |lost, _| lost.message());
                assert_eq!(said, Some(until_clicked(remote::NOT_SENT)));

                *session.pending.lock().unwrap() = own;
                wake.unbounded_send(()).unwrap();
                vcx.run_until_parked();
                assert!(lost.read_with(vcx, |lost, _| lost.has_own_screen()));
                if !then.is_empty() {
                    assert!(
                        lost.update_in(vcx, |lost, window, cx| lost.focus_terminal(window, cx))
                    );
                    vcx.refresh().unwrap();
                    vcx.simulate_keystrokes(then);
                    wait_answered(&lost, vcx);
                }
                assert_eq!(session.sent.lock().unwrap().len(), then.len());
                after.push(sent_before_the_new_screen(&lost, vcx));
            }
            assert_eq!(
                after,
                [0, 2],
                "sent before the new screen: after the refused key, after a key that was taken"
            );
        }

        /// Nor if the program does not take a note: that sent nothing either, so
        /// a key refused before it is still missing, as is the note itself.
        #[gpui::test]
        fn a_refused_note_holds_back_the_rest_of_its_line(cx: &mut TestAppContext) {
            let pane = PaneId(1);
            let mut after = Vec::new();
            for (key_refused_by, then) in [
                ("queue", ""),
                ("session", ""),
                ("", ""),
                ("", "scroll"),
                ("", "c"),
            ] {
                let session = TestBackend::with_text(pane, b"$ ");
                let (lost, vcx) = mount_terminal(Arc::clone(&session), cx);
                assert!(lost.update_in(vcx, |lost, window, cx| lost.focus_terminal(window, cx)));
                vcx.refresh().unwrap();
                match key_refused_by {
                    "queue" => {
                        // The session takes nothing while this is held.
                        let stalled = session.sent.lock().unwrap();
                        vcx.simulate_keystrokes(&["a"; INPUT_SLOTS + 1].join(" "));
                        drop(stalled);
                        wait_answered(&lost, vcx);
                    }
                    "session" => {
                        refuse_a_key(&lost, &session, vcx);
                    }
                    _ => {}
                }
                let sent = session.sent.lock().unwrap().len();

                assert!(lost.update_in(vcx, |lost, window, cx| {
                    lost.place_at_pointer("one\ntwo".into(), false, window, cx)
                }));
                wait_answered(&lost, vcx);
                let answer = lost.read_with(vcx, |lost, _| lost.input_error.clone());
                assert_eq!(answer.as_deref(), Some(NOTE_REFUSED));
                assert_eq!(session.sent.lock().unwrap().len(), sent);

                if !then.is_empty() {
                    if then == "scroll" {
                        lost.update(vcx, |lost, cx| {
                            lost.send_input(pane, Input::Scroll(Scroll::Lines(-1)), cx)
                        });
                    } else {
                        vcx.simulate_keystrokes(then);
                    }
                    wait_answered(&lost, vcx);
                    assert_eq!(session.sent.lock().unwrap().len(), sent + 1);
                }
                after.push(sent_before_the_new_screen(&lost, vcx));
            }
            assert_eq!(
                after,
                [0, 0, 0, 0, 2],
                "sent before the new screen: after a key the full queue refused and a refused \
                 note, after one the session refused and a note, after a note alone, after a \
                 scroll behind it, after a key that was taken"
            );
        }

        /// Why a note was refused is said also while something older is, which
        /// stays until the terminal is clicked.
        #[gpui::test]
        fn a_refused_note_is_said_beside_what_was_said_before(cx: &mut TestAppContext) {
            let mut after = Vec::new();
            for older in [NOT_TAKEN, NOT_PASTED] {
                let session = TestBackend::with_text(PaneId(1), b"$ ");
                let (view, vcx) = mount_terminal(Arc::clone(&session), cx);
                assert!(view.update_in(vcx, |view, window, cx| view.focus_terminal(window, cx)));
                vcx.refresh().unwrap();
                if older == NOT_TAKEN {
                    // The session takes nothing while this is held.
                    let stalled = session.sent.lock().unwrap();
                    vcx.simulate_keystrokes(&["a"; INPUT_SLOTS + 1].join(" "));
                    drop(stalled);
                    wait_answered(&view, vcx);
                } else {
                    view.update(vcx, |view, _| view.say_undelivered(None, Some(older)));
                }
                let before = view.read_with(vcx, |view, _| view.message());
                assert_eq!(before, Some(until_clicked(older)), "before the note");

                assert!(view.update_in(vcx, |view, window, cx| {
                    view.place_at_pointer("one\ntwo".into(), false, window, cx)
                }));
                wait_answered(&view, vcx);
                after.push(view.read_with(vcx, |view, _| view.message()).unwrap());
            }
            assert_eq!(
                after,
                [NOT_TAKEN, NOT_PASTED]
                    .map(|older| format!("{NOTE_REFUSED} {}", until_clicked(older))),
                "after the note: behind a key the full queue refused, then behind files"
            );
        }

        /// Until the person clicks, types or gives something else: not by what they
        /// scroll or point at, nor by the paths of files dropped before the note.
        #[gpui::test]
        fn a_refused_note_is_said_until_the_person_goes_on(cx: &mut TestAppContext) {
            let pane = PaneId(1);
            let mut said = Vec::new();
            for (screen, act) in [
                (&b"$ "[..], "wheel"),
                (&b"$ "[..], "shift-pageup"),
                (&b"\x1b[?1003h$ "[..], "move"),
                (&b"$ "[..], "paths"),
            ] {
                let session = TestBackend::with_text(pane, screen);
                let (view, vcx) = mount_terminal(Arc::clone(&session), cx);
                assert!(view.update_in(vcx, |view, window, cx| {
                    view.place_at_pointer("one\ntwo".into(), false, window, cx)
                }));
                wait_answered(&view, vcx);
                vcx.refresh().unwrap();
                let before = view.read_with(vcx, |view, _| view.message());
                assert_eq!(before.as_deref(), Some(NOTE_REFUSED), "before {act}");

                let (bounds, cell) = view
                    .read_with(vcx, |view, _| view.grid_bounds_and_cell())
                    .unwrap();
                let position = bounds.origin + point(cell.width * 1.5, cell.height * 1.5);
                match act {
                    "wheel" => vcx.simulate_event(gpui::ScrollWheelEvent {
                        position,
                        delta: gpui::ScrollDelta::Lines(point(0., 3.)),
                        modifiers: Modifiers::none(),
                        touch_phase: gpui::TouchPhase::Moved,
                    }),
                    "move" => vcx.simulate_mouse_move(position, None, Modifiers::none()),
                    // As an upload does that ends now.
                    "paths" => assert!(view.update(vcx, |view, cx| {
                        view.queue_input(pane, Input::Paste("'/copy/a.txt'".into()), cx)
                    })),
                    keys => vcx.simulate_keystrokes(keys),
                }
                wait_answered(&view, vcx);
                assert!(!session.sent.lock().unwrap().is_empty(), "{act} went out");
                let after = view.read_with(vcx, |view, _| view.message());
                said.push((act, after.unwrap_or_default()));
            }
            assert_eq!(
                said,
                [
                    ("wheel", NOTE_REFUSED.to_owned()),
                    ("shift-pageup", NOTE_REFUSED.to_owned()),
                    ("move", NOTE_REFUSED.to_owned()),
                    ("paths", NOTE_REFUSED.to_owned()),
                ]
            );
        }

        /// A key ends it as it is typed, however long the session takes with it.
        #[gpui::test]
        fn a_key_ends_why_a_note_was_refused_at_once(cx: &mut TestAppContext) {
            let after = [false, true].map(|has_images| {
                let session = TestBackend::with_text(PaneId(1), b"$ ");
                let (view, vcx) = mount_terminal(Arc::clone(&session), cx);
                view.update(vcx, |view, _| {
                    view.route_files(|_| files::Route::Unavailable);
                });
                view.update_in(vcx, |view, window, cx| {
                    view.place_at_pointer("one\ntwo".into(), has_images, window, cx)
                });
                wait_answered(&view, vcx);
                assert!(view.update_in(vcx, |view, window, cx| view.focus_terminal(window, cx)));
                vcx.refresh().unwrap();
                // The first key after the pointer draws the window anyway.
                vcx.simulate_keystrokes("shift-pageup");
                wait_answered(&view, vcx);
                assert!(vcx.debug_bounds("terminal-message-words").is_some());

                // The session answers nothing while this is held.
                let unanswered = session.sent.lock().unwrap();
                vcx.simulate_keystrokes("c");
                let painted = vcx.debug_bounds("terminal-message-words").is_some();
                drop(unanswered);
                wait_answered(&view, vcx);
                (painted, view.read_with(vcx, |view, _| view.message()))
            });
            assert_eq!(
                after,
                [(false, None), (false, None)],
                "painted before the key's answer, and said after it: a note of two lines, \
                 then one with images"
            );
        }

        /// Also one whose pane has ended: that it was not sent is said alone.
        #[gpui::test]
        fn a_key_into_an_ended_pane_ends_why_a_note_was_refused(cx: &mut TestAppContext) {
            let after = [false, true].map(|has_images| {
                let session = TestBackend::with_text(PaneId(1), b"$ ");
                let (view, vcx) = mount_terminal(Arc::clone(&session), cx);
                view.update(vcx, |view, _| {
                    view.route_files(|_| files::Route::Unavailable);
                });
                view.update_in(vcx, |view, window, cx| {
                    view.place_at_pointer("one\ntwo".into(), has_images, window, cx)
                });
                wait_answered(&view, vcx);
                assert!(view.update_in(vcx, |view, window, cx| view.focus_terminal(window, cx)));
                vcx.refresh().unwrap();
                let said = view.read_with(vcx, |view, _| view.message());
                assert!(said.is_some(), "before the key");
                view.update(vcx, |view, _| view.grid.borrow_mut().screens.clear());
                vcx.simulate_keystrokes("c");
                view.read_with(vcx, |view, _| view.message())
            });
            let not_sent = Some(until_clicked(remote::NOT_SENT));
            assert_eq!(
                after,
                [not_sent.clone(), not_sent],
                "after a note of two lines, then after one with images"
            );
        }

        /// Of several notes only the last one's reason is said, also while the
        /// session has not answered it, or answers the one before late.
        #[gpui::test]
        fn a_refused_note_is_not_said_to_have_failed_as_the_one_before(cx: &mut TestAppContext) {
            let session = TestBackend::with_text(PaneId(1), b"$ ");
            let (view, vcx) = mount_terminal(Arc::clone(&session), cx);
            view.update(vcx, |view, _| {
                view.route_files(|_| files::Route::Unavailable);
            });
            let (line, lines, images) = (("one", false), ("one\ntwo", false), ("one", true));
            for (notes, before, after) in [
                (&[lines][..], "", NOTE_REFUSED),
                (&[images][..], NOTE_HAS_IMAGES, NOTE_HAS_IMAGES),
                (&[lines][..], "", NOTE_REFUSED),
                (&[lines, images][..], NOTE_HAS_IMAGES, NOTE_HAS_IMAGES),
                (&[line, lines, images][..], NOTE_HAS_IMAGES, NOTE_HAS_IMAGES),
                (&[lines, lines][..], "", NOTE_REFUSED),
                (&[line][..], "", ""),
            ] {
                // The session answers nothing while this is held.
                let unanswered = session.sent.lock().unwrap();
                for (text, has_images) in notes {
                    view.update_in(vcx, |view, window, cx| {
                        view.place_at_pointer((*text).into(), *has_images, window, cx)
                    });
                }
                let said = |vcx: &mut gpui::VisualTestContext| {
                    view.read_with(vcx, |view, _| view.message())
                        .unwrap_or_default()
                };
                let unanswered_said = said(vcx);
                drop(unanswered);
                wait_answered(&view, vcx);
                assert_eq!(
                    (unanswered_said.as_str(), said(vcx).as_str()),
                    (before, after),
                    "before and after the answer to {notes:?}"
                );
            }
        }

        /// Nor of files behind it that are not sent, also if the note is answered
        /// only then.
        #[gpui::test]
        fn a_file_that_failed_brings_no_earlier_notes_reason_back(cx: &mut TestAppContext) {
            let file = ExternalPaths([PathBuf::from("/tmp/a.txt")].into_iter().collect());
            let said = [false, true].map(|late| {
                let session = TestBackend::with_text(PaneId(1), b"$ ");
                let (view, vcx) = mount_terminal(Arc::clone(&session), cx);
                view.update(vcx, |view, _| {
                    view.route_files(|_| files::Route::Unavailable);
                });
                // The session answers nothing while this is held.
                let unanswered = session.sent.lock().unwrap();
                view.update_in(vcx, |view, window, cx| {
                    view.place_at_pointer("one\ntwo".into(), false, window, cx)
                });
                let unanswered = if late {
                    Some(unanswered)
                } else {
                    drop(unanswered);
                    wait_answered(&view, vcx);
                    None
                };
                view.update(vcx, |view, cx| view.receive_paths(PaneId(1), &file, cx));
                drop(unanswered);
                wait_answered(&view, vcx);
                view.read_with(vcx, |view, _| view.message()).unwrap()
            });
            let not_sent = "File not sent. Check the agent’s profile and machine, then try again.";
            assert_eq!(said, [not_sent; 2], "answered before, then late");
        }

        /// Nor of a paste behind it, or of a note that found no room.
        #[gpui::test]
        fn a_paste_or_a_note_not_taken_is_said_for_its_own_reason(cx: &mut TestAppContext) {
            let pane = PaneId(1);
            let mut said = Vec::new();
            for (text, has_images, late) in [
                ("one", true, false),
                ("one\ntwo", false, false),
                ("one\ntwo", false, true),
            ] {
                let session = TestBackend::with_text(pane, b"$ ");
                let (view, vcx) = mount_terminal(Arc::clone(&session), cx);
                view.update(vcx, |view, _| {
                    view.route_files(|_| files::Route::Unavailable);
                });
                // The session answers nothing while this is held.
                let unanswered = late.then(|| session.sent.lock().unwrap());
                view.update_in(vcx, |view, window, cx| {
                    view.place_at_pointer(text.into(), has_images, window, cx)
                });
                if !late {
                    wait_answered(&view, vcx);
                }
                view.update_in(vcx, |view, window, cx| {
                    if has_images {
                        view.send_input(pane, Input::Paste("one\ntwo".into()), cx)
                    } else {
                        view.fill_queue();
                        view.place_at_pointer("one".into(), false, window, cx)
                    }
                });
                drop(unanswered);
                wait_answered(&view, vcx);
                said.push(view.read_with(vcx, |view, _| view.message()).unwrap());
            }
            let no_room = until_clicked(NOT_TAKEN);
            assert_eq!(
                said,
                [PASTE_REFUSED.to_owned(), no_room.clone(), no_room],
                "after a paste behind a note with images, then after a note the full queue \
                 refused behind one of two lines, answered before, then late"
            );
        }

        /// Nor of a paste whose pane has ended.
        #[gpui::test]
        fn a_paste_into_an_ended_pane_is_said_for_its_own_reason(cx: &mut TestAppContext) {
            let said = [false, true].map(|late| {
                let session = TestBackend::with_text(PaneId(1), b"$ ");
                let (view, vcx) = mount_terminal(Arc::clone(&session), cx);
                // The session answers nothing while this is held.
                let unanswered = late.then(|| session.sent.lock().unwrap());
                assert!(view.update_in(vcx, |view, window, cx| {
                    view.place_at_pointer("one\ntwo".into(), false, window, cx)
                }));
                if !late {
                    wait_answered(&view, vcx);
                }
                vcx.refresh().unwrap();
                view.update(vcx, |view, _| view.grid.borrow_mut().screens.clear());
                vcx.write_to_clipboard(ClipboardItem::new_string("text".into()));
                vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
                    "cmd-v"
                } else {
                    "ctrl-shift-v"
                });
                drop(unanswered);
                wait_answered(&view, vcx);
                view.read_with(vcx, |view, _| view.message())
            });
            let not_sent = Some(until_clicked(remote::NOT_SENT));
            assert_eq!(
                said,
                [not_sent.clone(), not_sent],
                "the note before it answered before, then late"
            );
        }

        /// A file whose path a paste can't carry as it is: nothing is pasted, not
        /// even of the files beside it, and the pane says why.
        #[gpui::test]
        fn a_file_whose_name_cannot_be_pasted_says_so(cx: &mut TestAppContext) {
            use std::os::unix::ffi::OsStrExt;
            let mut said = Vec::new();
            for name in [&b"/tmp/a\nb.txt"[..], b"/tmp/Icon\r", b"/tmp/\xff.txt"] {
                for pasted in [false, true] {
                    let session = TestBackend::with_text(PaneId(1), b"$ ");
                    let (view, vcx) = mount_terminal(Arc::clone(&session), cx);
                    assert!(
                        view.update_in(vcx, |view, window, cx| view.focus_terminal(window, cx))
                    );
                    vcx.refresh().unwrap();
                    let name = PathBuf::from(std::ffi::OsStr::from_bytes(name));
                    let files =
                        ExternalPaths([PathBuf::from("/tmp/a.txt"), name].into_iter().collect());
                    if pasted {
                        vcx.write_to_clipboard(ClipboardItem {
                            entries: vec![gpui::ClipboardEntry::ExternalPaths(files)],
                        });
                        vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
                            "cmd-v"
                        } else {
                            "ctrl-shift-v"
                        });
                    } else {
                        view.update_in(vcx, |view, window, cx| view.drop_files(&files, window, cx));
                    }
                    wait_answered(&view, vcx);
                    assert!(session.sent.lock().unwrap().is_empty(), "nothing is pasted");
                    said.push(
                        view.read_with(vcx, |view, _| view.message())
                            .unwrap_or_default(),
                    );
                }
            }
            assert_eq!(
                said, [NAME_NOT_PASTED; 6],
                "dropped, then pasted: a line break, a carriage return, no valid text"
            );
        }

        /// It is said of the files given last alone, until the person goes on.
        #[gpui::test]
        fn a_name_that_cannot_be_pasted_is_said_until_the_person_goes_on(cx: &mut TestAppContext) {
            let pane = PaneId(1);
            let mut wrong = Vec::new();
            for (first, late, then, after) in [
                ("lines", false, "name", NAME_NOT_PASTED),
                ("lines", true, "name", NAME_NOT_PASTED),
                ("images", false, "name", NAME_NOT_PASTED),
                ("name", false, "wheel", NAME_NOT_PASTED),
                ("name", false, "lines", NOTE_REFUSED),
                ("name", false, "images", NOTE_HAS_IMAGES),
                ("name", false, "file", ""),
                ("name", false, "image", ""),
                ("name", false, "key", ""),
                ("name", false, "click", ""),
            ] {
                let session = TestBackend::with_text(pane, b"$ ");
                let (view, vcx) = mount_terminal(Arc::clone(&session), cx);
                view.update_in(vcx, |view, window, cx| view.focus_terminal(window, cx));
                vcx.refresh().unwrap();
                let (bounds, cell) = view
                    .read_with(vcx, |view, _| view.grid_bounds_and_cell())
                    .unwrap();
                let position = bounds.origin + point(cell.width * 1.5, cell.height * 1.5);
                // The session answers nothing while this is held.
                let unanswered = late.then(|| session.sent.lock().unwrap());
                for act in [first, then] {
                    match act {
                        "wheel" => vcx.simulate_event(gpui::ScrollWheelEvent {
                            position,
                            delta: gpui::ScrollDelta::Lines(point(0., 3.)),
                            modifiers: Modifiers::none(),
                            touch_phase: gpui::TouchPhase::Moved,
                        }),
                        "key" => vcx.simulate_keystrokes("c"),
                        "click" => vcx.simulate_click(position, Modifiers::none()),
                        "name" | "file" => {
                            let name = if act == "name" { "/tmp/a\nb" } else { "/tmp/a" };
                            let files = ExternalPaths([PathBuf::from(name)].into_iter().collect());
                            view.update(vcx, |view, cx| view.receive_paths(pane, &files, cx));
                        }
                        "image" => {
                            let png = gpui::Image::from_bytes(gpui::ImageFormat::Png, vec![0]);
                            let item = ClipboardItem::new_image(&png);
                            view.update(vcx, |view, cx| view.paste_clipboard(pane, item, cx));
                        }
                        note => {
                            view.update_in(vcx, |view, window, cx| {
                                let has_images = note == "images";
                                if has_images {
                                    view.route_files(|_| files::Route::Unavailable);
                                }
                                let text = if has_images { "one" } else { "one\ntwo" };
                                view.place_at_pointer(text.into(), has_images, window, cx);
                                view.file_route = None;
                            });
                        }
                    }
                    if !late {
                        wait_answered(&view, vcx);
                    }
                }
                drop(unanswered);
                wait_answered(&view, vcx);
                let said = view.read_with(vcx, |view, _| view.message());
                if said.as_deref().unwrap_or_default() != after {
                    wrong.push((first, late, then, said));
                }
            }
            assert!(
                wrong.is_empty(),
                "first, answered late, then, said: {wrong:?}"
            );
        }

        /// A key typed before the note's answer comes was typed last, and arrived.
        #[gpui::test]
        fn a_key_right_behind_a_refused_note_holds_nothing_back(cx: &mut TestAppContext) {
            let session = TestBackend::with_text(PaneId(1), b"$ ");
            let (lost, vcx) = mount_terminal(Arc::clone(&session), cx);
            assert!(lost.update_in(vcx, |lost, window, cx| lost.focus_terminal(window, cx)));
            vcx.refresh().unwrap();
            // The session answers nothing while this is held.
            let stalled = session.sent.lock().unwrap();
            assert!(lost.update_in(vcx, |lost, window, cx| {
                lost.place_at_pointer("one\ntwo".into(), false, window, cx)
            }));
            vcx.simulate_keystrokes("c");
            let waiting = lost.read_with(vcx, |lost, _| lost.input_queue.unanswered.borrow().len());
            assert_eq!(waiting, 2, "the note and the key");
            drop(stalled);
            wait_answered(&lost, vcx);
            assert_eq!(session.sent.lock().unwrap().len(), 1, "the key alone");
            let sent = sent_before_the_new_screen(&lost, vcx);
            assert_eq!(sent, 2, "sent before the new screen");
        }

        /// Another program in the pane, whose view keeps no last screen, never
        /// had the beginning of that line.
        #[gpui::test]
        fn a_refused_key_holds_nothing_back_from_another_program(cx: &mut TestAppContext) {
            let pane = PaneId(1);
            let (exited, vcx) = mount_terminal(TestBackend::with_text(pane, b"old text"), cx);
            let (other, vcx) = mount_terminal(TestBackend::with_text(pane, b"new text"), vcx);
            exited.update(vcx, |exited, _| exited.refused_typing = true);
            other.update(vcx, |other, cx| other.replace(exited.read(cx)));
            assert!(other.read_with(vcx, |other, _| other.has_own_screen()));
            let sent = sent_before_the_new_screen(&other, vcx);
            assert_eq!(sent, 2, "sent once the other program's connection was lost");
        }

        /// Files still on their way go nowhere once their view is gone, and
        /// it may have said so a moment before. Typed input comes first.
        #[gpui::test]
        fn files_that_were_not_pasted_are_said_by_every_next_view(cx: &mut TestAppContext) {
            const FILES: &str = "The agent or pane changed. No paths were pasted.";
            let terminal = || TestBackend::with_text(PaneId(1), b"$ ");
            let (lost, vcx) = mount_terminal(terminal(), cx);
            let (next, vcx) = mount_terminal(terminal(), vcx);
            let (last, vcx) = mount_terminal(terminal(), vcx);
            let unsent = remote::NOT_SENT;
            for (transferring, typed, said, then) in [
                (true, None, None, FILES.to_owned()),
                (
                    false,
                    None,
                    Some(format!("a.txt: Machine unreachable. · {FILES}")),
                    FILES.to_owned(),
                ),
                (true, Some(unsent), None, format!("{unsent} {FILES}")),
            ] {
                lost.update(vcx, |lost, _| {
                    lost.transferring = transferring;
                    lost.typed_lost = typed;
                    lost.input_rejection = said;
                });
                next.update(vcx, |next, cx| next.replace(lost.read(cx)));
                last.update(vcx, |last, cx| last.replace(next.read(cx)));
                for view in [&next, &last] {
                    let message = view.read_with(vcx, |view, _| view.message());
                    assert_eq!(message, Some(until_clicked(&then)));
                }
            }
        }

        /// A key can be refused after that, in the view whose session is over
        /// or in the next one before its own screen. Neither hides the other.
        #[gpui::test]
        fn a_refused_key_leaves_what_is_said_of_files(cx: &mut TestAppContext) {
            const FILES: &str = "The agent or pane changed. No paths were pasted.";
            let both = until_clicked(&format!("{} {FILES}", remote::NOT_SENT));
            let pane = PaneId(1);
            let type_into = |view: &gpui::Entity<TerminalView>,
                             vcx: &mut gpui::VisualTestContext,
                             keys: &str| {
                vcx.refresh().unwrap();
                vcx.simulate_keystrokes(keys);
                view.read_with(vcx, |view, _| view.message())
            };
            let session = TestBackend::with_text(pane, b"$ ");
            let (lost, vcx) = mount_terminal(Arc::clone(&session), cx);
            assert!(lost.update_in(vcx, |lost, window, cx| lost.focus_terminal(window, cx)));
            session.closed.store(true, Ordering::Release);
            session.finished.store(true, Ordering::Release);
            lost.update(vcx, |lost, _| {
                lost.input_rejection = Some(format!("a.txt: Machine unreachable. · {FILES}"));
            });
            let in_the_lost = type_into(&lost, vcx, "a");

            let session = TestBackend::with_text(pane, b"$ ");
            session.take_update();
            let (next, vcx) = mount_terminal(session, vcx);
            // Another file, so that the next view begins with both.
            lost.update(vcx, |lost, _| lost.transferring = true);
            next.update(vcx, |next, cx| {
                next.keep_last_screen(lost.read(cx));
                next.replace(lost.read(cx));
            });
            assert!(next.update_in(vcx, |next, window, cx| next.focus_terminal(window, cx)));
            let in_the_next = type_into(&next, vcx, "b");
            assert_eq!([in_the_lost, in_the_next], [Some(both.clone()), Some(both)]);

            let (bounds, cell) = next
                .read_with(vcx, |next, _| next.grid_bounds_and_cell())
                .unwrap();
            let inside = bounds.origin + point(cell.width * 1.5, cell.height * 1.5);
            vcx.simulate_click(inside, Modifiers::none());
            assert_eq!(next.read_with(vcx, |next, _| next.message()), None);
        }

        /// The session can refuse one too, that waited in vain for a slow
        /// screen. This is said until the next input arrives, the files longer.
        #[gpui::test]
        fn a_key_the_session_refuses_is_said_beside_the_files(cx: &mut TestAppContext) {
            let pane = PaneId(1);
            let (lost, vcx) = mount_terminal(TestBackend::with_text(pane, b"$ "), cx);
            let session = TestBackend::with_text(pane, b"$ ");
            let (next, vcx) = mount_terminal(Arc::clone(&session), vcx);
            lost.update(vcx, |lost, _| lost.transferring = true);
            next.update(vcx, |next, cx| next.replace(lost.read(cx)));
            assert!(next.update_in(vcx, |next, window, cx| next.focus_terminal(window, cx)));
            vcx.refresh().unwrap();

            session.refuse_next();
            let said = ["a", "c"].map(|key| {
                vcx.simulate_keystrokes(key);
                let deadline = Instant::now() + Duration::from_secs(5);
                while !next.read_with(vcx, |next, _| next.input_answered()) {
                    assert!(Instant::now() < deadline, "{key} was not answered");
                    std::thread::sleep(Duration::from_millis(1));
                    vcx.run_until_parked();
                }
                next.read_with(vcx, |next, _| next.message())
            });
            let both = format!("{} {NOT_PASTED}", remote::NOT_SENT);
            assert_eq!(
                said,
                [both.as_str(), NOT_PASTED].map(|said| Some(until_clicked(said))),
                "after a refused key, then after one that arrived"
            );
            assert_eq!(session.sent.lock().unwrap().len(), 1);
        }

        fn wait_answered(view: &gpui::Entity<TerminalView>, vcx: &mut gpui::VisualTestContext) {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !view.read_with(vcx, |view, _| view.input_answered()) {
                assert!(Instant::now() < deadline, "the input was not answered");
                std::thread::sleep(Duration::from_millis(1));
                vcx.run_until_parked();
            }
        }

        /// Type a key that the session refuses. Returns what is said then.
        fn refuse_a_key(
            view: &gpui::Entity<TerminalView>,
            session: &TestBackend,
            vcx: &mut gpui::VisualTestContext,
        ) -> Option<String> {
            assert!(view.update_in(vcx, |view, window, cx| view.focus_terminal(window, cx)));
            vcx.refresh().unwrap();
            session.refuse_next();
            vcx.simulate_keystrokes("a");
            wait_answered(view, vcx);
            view.read_with(vcx, |view, _| view.message())
        }

        /// Click a cell. Returns what is said once the program has the click.
        fn click_inside(
            view: &gpui::Entity<TerminalView>,
            vcx: &mut gpui::VisualTestContext,
        ) -> Option<String> {
            let (bounds, cell) = view
                .read_with(vcx, |view, _| view.grid_bounds_and_cell())
                .unwrap();
            let inside = bounds.origin + point(cell.width * 1.5, cell.height * 1.5);
            vcx.simulate_click(inside, Modifiers::none());
            wait_answered(view, vcx);
            view.read_with(vcx, |view, _| view.message())
        }

        /// Type two keys into the view that takes the place of the `lost` one,
        /// before its own screen is there. Returns how many went out.
        fn sent_before_the_new_screen(
            lost: &gpui::Entity<TerminalView>,
            vcx: &mut gpui::VisualTestContext,
        ) -> usize {
            let session = TestBackend::with_text(PaneId(1), b"$ ");
            session.take_update();
            let (next, vcx) = mount_terminal(Arc::clone(&session), vcx);
            next.update(vcx, |next, cx| {
                next.keep_last_screen(lost.read(cx));
                next.replace(lost.read(cx));
            });
            assert!(next.update_in(vcx, |next, window, cx| next.focus_terminal(window, cx)));
            vcx.refresh().unwrap();
            vcx.simulate_keystrokes("b enter");
            wait_answered(&next, vcx);
            session.sent.lock().unwrap().len()
        }

        /// The click dismisses it alone and beside files, and the view opened
        /// after a reconnect does not say it again.
        #[gpui::test]
        fn a_click_dismisses_a_key_the_session_refused(cx: &mut TestAppContext) {
            let pane = PaneId(1);
            let both = until_clicked(&format!("{} {NOT_PASTED}", remote::NOT_SENT));
            let mut after = Vec::new();
            for (files, before) in [(None, remote::NOT_SENT), (Some(NOT_PASTED), both.as_str())] {
                let session = TestBackend::with_text(pane, b"$ ");
                let (view, vcx) = mount_terminal(Arc::clone(&session), cx);
                view.update(vcx, |view, _| view.say_undelivered(None, files));
                let said = refuse_a_key(&view, &session, vcx);
                assert_eq!(said.as_deref(), Some(before), "before the click");
                let clicked = click_inside(&view, vcx);

                let (next, vcx) = mount_terminal(TestBackend::with_text(pane, b"$ "), vcx);
                next.update(vcx, |next, cx| next.replace(view.read(cx)));
                after.push((clicked, next.read_with(vcx, |next, _| next.message())));
            }
            assert_eq!(
                after,
                [(None, None), (None, None)],
                "after the click, then in the next view: the key alone, then beside files"
            );
        }

        /// A session that drops a scroll or a click repeats its last refusal.
        #[gpui::test]
        fn a_dismissed_refusal_is_said_again_only_of_typed_input(cx: &mut TestAppContext) {
            const REFUSAL: &str = "Watch-only terminal";
            let (view, vcx) = mount_terminal(TestBackend::with_text(PaneId(1), b"$ "), cx);
            let answer = |typed, vcx: &mut gpui::VisualTestContext| {
                view.update(vcx, |view, cx| {
                    view.input_queue.unanswered.borrow_mut().push_back(typed);
                    view.take_answer(Some(REFUSAL.into()), cx);
                    view.message()
                })
            };
            assert_eq!(answer(true, vcx).as_deref(), Some(REFUSAL));
            assert_eq!(click_inside(&view, vcx), None);
            assert_eq!(answer(false, vcx), None, "after a dropped scroll");
            assert_eq!(answer(true, vcx).as_deref(), Some(REFUSAL));
        }

        /// The program still lacks a dismissed key, also when it takes the click
        /// itself. A session that drops the click only repeats what it said.
        #[gpui::test]
        fn a_dismissed_key_still_holds_back_the_rest_of_its_line(cx: &mut TestAppContext) {
            let pane = PaneId(1);
            let mut after = Vec::new();
            for (screen, press_refused, taken) in [
                (&b"$ "[..], false, 0),
                (&b"\x1b[?1000h$ "[..], false, 2),
                (&b"\x1b[?1000h$ "[..], true, 0),
            ] {
                let session = TestBackend::with_text(pane, screen);
                let (lost, vcx) = mount_terminal(Arc::clone(&session), cx);
                refuse_a_key(&lost, &session, vcx);
                if press_refused {
                    session.refuse_next();
                }
                let clicked = click_inside(&lost, vcx);
                if press_refused {
                    assert!(session.refuses.lock().unwrap().is_none(), "no press came");
                } else {
                    let sent = session.sent.lock().unwrap();
                    assert_eq!(sent.len(), taken, "the press and its release");
                }

                after.push((clicked, sent_before_the_new_screen(&lost, vcx)));
            }
            assert_eq!(
                after,
                [(None, 0), (None, 0), (None, 0)],
                "what is said after the click, and the keys sent without the first: \
                 a click in the view, one the program took, one the session dropped"
            );
        }

        /// A test's window counts as the one in front, yet hears so only once it
        /// comes back.
        fn bring_to_front(vcx: &mut gpui::VisualTestContext) {
            vcx.deactivate_window();
            vcx.update(|window, _| window.activate_window());
            vcx.run_until_parked();
        }

        /// The middle of a cell of the first pane.
        fn cell_at(
            view: &gpui::Entity<TerminalView>,
            vcx: &mut gpui::VisualTestContext,
            row: f32,
            col: f32,
        ) -> gpui::Point<Pixels> {
            let (bounds, cell) = view
                .read_with(vcx, |view, _| view.grid_bounds_and_cell())
                .unwrap();
            bounds.origin + point(cell.width * (col + 0.5), cell.height * (row + 0.5))
        }

        /// Also in a program that takes clicks, which then hears nothing of it.
        /// Any other click is the terminal's own, as before.
        fn opens_the_address(screen: &[u8], cx: &mut TestAppContext) {
            let session = TestBackend::with_text(PaneId(1), screen);
            let (view, vcx) = mount_terminal(Arc::clone(&session), cx);
            bring_to_front(vcx);
            let on = cell_at(&view, vcx, 0., 10.);
            let beside = cell_at(&view, vcx, 0., 1.);
            let away = cell_at(&view, vcx, 5., 10.);
            let held = Modifiers::secondary_key();

            vcx.simulate_click(beside, held);
            vcx.simulate_click(on, Modifiers::none());
            vcx.simulate_mouse_move(on, None, held);
            vcx.simulate_mouse_down(on, MouseButton::Left, held);
            vcx.simulate_mouse_move(away, Some(MouseButton::Left), held);
            vcx.simulate_mouse_move(on, Some(MouseButton::Left), held);
            vcx.simulate_mouse_up(on, MouseButton::Left, held);
            assert_eq!(
                vcx.opened_url(),
                None,
                "beside it, without the key, dragged off and back"
            );

            // A release that macOS reports for another button leaves nothing behind.
            vcx.simulate_mouse_down(on, MouseButton::Left, held);
            vcx.simulate_mouse_up(on, MouseButton::Right, held);
            vcx.simulate_mouse_up(on, MouseButton::Left, held);
            assert_eq!(vcx.opened_url(), None, "let go as another button");

            // The program may hear of the pointer, not of the click.
            vcx.simulate_mouse_move(on, None, held);
            wait_answered(&view, vcx);
            let before = session.sent.lock().unwrap().len();
            vcx.simulate_click(on, held);
            assert_eq!(vcx.opened_url().as_deref(), Some("https://example.com/a"));
            wait_answered(&view, vcx);
            assert_eq!(session.sent.lock().unwrap().len(), before);
        }

        #[gpui::test]
        fn a_click_with_the_key_held_opens_the_address_under_it(cx: &mut TestAppContext) {
            opens_the_address(b"see https://example.com/a for it", cx);
        }

        #[gpui::test]
        fn an_address_opens_in_a_program_that_takes_clicks(cx: &mut TestAppContext) {
            opens_the_address(
                b"\x1b[?1000h\x1b[?1006hsee https://example.com/a for it",
                cx,
            );
        }

        /// Not what a notice covers, and what was drawn, not what came since.
        #[gpui::test]
        fn a_click_opens_only_the_address_in_sight(cx: &mut TestAppContext) {
            let session =
                TestBackend::with_text(PaneId(1), b"https://a.dev\x1b[10;1Hhttps://b.dev");
            let (view, vcx) = mount_terminal(Arc::clone(&session), cx);
            bring_to_front(vcx);
            let held = Modifiers::secondary_key();
            vcx.simulate_resize(size(px(600.), {
                let (_, cell) = view
                    .read_with(vcx, |view, _| view.grid_bounds_and_cell())
                    .unwrap();
                cell.height * 10.
            }));
            view.update(vcx, |view, cx| {
                view.input_rejection = Some("Click was not sent".into());
                cx.notify();
            });
            vcx.run_until_parked();
            let foot = cell_at(&view, vcx, 9., 9.);
            vcx.simulate_mouse_move(foot, None, held);
            vcx.simulate_click(foot, held);
            assert_eq!(vcx.opened_url(), None, "under the notice");

            let top = cell_at(&view, vcx, 0., 9.);
            vcx.simulate_mouse_move(top, None, held);
            vcx.run_until_parked();
            view.update(vcx, |view, _| {
                let mut terminal = agent_interface_term::Terminal::new(40, 10, 0).unwrap();
                terminal.write(b"https://c.dev");
                let mut screen = Screen::default();
                terminal.read_screen(&mut screen).unwrap();
                view.grid.borrow_mut().screens.insert(PaneId(1), screen);
            });
            vcx.simulate_click(top, held);
            assert_eq!(vcx.opened_url().as_deref(), Some("https://a.dev"));
        }

        #[gpui::test]
        fn opening_an_address_clears_a_selection_beside_it(cx: &mut TestAppContext) {
            let session = TestBackend::with_text(PaneId(1), b"see https://a.dev");
            let (view, vcx) = mount_terminal(session, cx);
            bring_to_front(vcx);
            let held = Modifiers::secondary_key();
            let [first, last, on] = [0., 2., 9.].map(|col| cell_at(&view, vcx, 0., col));
            vcx.simulate_mouse_down(first, MouseButton::Left, Modifiers::none());
            vcx.simulate_mouse_move(last, Some(MouseButton::Left), Modifiers::none());
            vcx.simulate_mouse_up(last, MouseButton::Left, Modifiers::none());
            let selects = |vcx: &mut gpui::VisualTestContext| {
                view.read_with(vcx, |view, _| view.grid.borrow().selection.is_some())
            };
            assert!(selects(vcx));
            vcx.simulate_mouse_move(on, None, held);
            vcx.simulate_click(on, held);
            assert_eq!(vcx.opened_url().as_deref(), Some("https://a.dev"));
            assert!(!selects(vcx));
        }

        /// What follows `a.dev` under the tag could make it another address.
        #[gpui::test]
        fn an_address_partly_under_a_tag_opens_nothing(cx: &mut TestAppContext) {
            let session = TestBackend::with_text(PaneId(1), b"https://a.dev.example.org");
            let (view, vcx) = mount_terminal(session, cx);
            bring_to_front(vcx);
            let held = Modifiers::secondary_key();
            let (bounds, cell) = view
                .read_with(vcx, |view, _| view.grid_bounds_and_cell())
                .unwrap();
            let on = cell_at(&view, vcx, 0., 9.);
            let lie = |col: f32, vcx: &mut gpui::VisualTestContext| {
                let place = Bounds::new(
                    bounds.origin + point(cell.width * col, px(0.)),
                    size(cell.width * 12., cell.height),
                );
                view.read_with(vcx, |view, _| view.tag()(&[place]));
            };
            lie(13., vcx);
            vcx.simulate_mouse_move(on, None, held);
            vcx.simulate_click(on, held);
            assert_eq!(vcx.opened_url(), None, "its end is under the tag");

            // Beside one it opens as ever.
            lie(25., vcx);
            vcx.simulate_mouse_move(on + point(cell.width, px(0.)), None, held);
            vcx.simulate_click(on, held);
            let opened = vcx.opened_url();
            assert_eq!(opened.as_deref(), Some("https://a.dev.example.org"));
        }

        /// They stand close together, as in a list of pull requests.
        #[gpui::test]
        fn a_press_dragged_to_the_next_address_opens_neither(cx: &mut TestAppContext) {
            let session = TestBackend::with_text(PaneId(1), b"https://a.dev/1\r\nhttps://a.dev/2");
            let (view, vcx) = mount_terminal(session, cx);
            bring_to_front(vcx);
            let held = Modifiers::secondary_key();
            let first = cell_at(&view, vcx, 0.3, 5.);
            let second = cell_at(&view, vcx, 1., 5.);
            vcx.simulate_mouse_move(first, None, held);
            vcx.simulate_mouse_down(first, MouseButton::Left, held);
            vcx.simulate_mouse_move(second, Some(MouseButton::Left), held);
            vcx.simulate_mouse_up(second, MouseButton::Left, held);
            assert_eq!(vcx.opened_url(), None);
        }

        /// A new layout that is not drawn yet moves nothing under the pointer.
        #[gpui::test]
        fn a_click_beside_the_underlined_address_opens_nothing(cx: &mut TestAppContext) {
            let session = TestBackend::with_text(PaneId(1), b"https://a.dev");
            let (view, vcx) = mount_terminal(session, cx);
            bring_to_front(vcx);
            let held = Modifiers::secondary_key();
            let [on, behind] = [5., 13.].map(|col| cell_at(&view, vcx, 0., col));
            vcx.simulate_mouse_move(on, None, held);
            view.update(vcx, |view, _| view.grid.borrow_mut().layout[0].left = 1);
            vcx.simulate_mouse_down(behind, MouseButton::Left, held);
            vcx.simulate_mouse_up(behind, MouseButton::Left, held);
            assert_eq!(vcx.opened_url(), None);
        }

        #[test]
        fn the_line_under_an_address_shows_on_reversed_colours() {
            let appearance = test_appearance();
            let font = gpui::font("Menlo");
            let style = PaintStyle {
                appearance: &appearance,
                cell: size(px(8.), px(16.)),
                batch_ascii: true,
                font: &font,
            };
            let reversed = Style {
                attributes: Attributes::INVERSE,
                ..Style::default()
            };
            let ground = style.background(reversed);
            let line = style.address_line(reversed, false, false).unwrap();
            assert!(ground.is_some() && line.color != ground);
        }

        /// Only while the key is held, and only the address under the pointer.
        #[gpui::test]
        fn the_address_a_click_would_open_is_underlined(cx: &mut TestAppContext) {
            let session = TestBackend::with_text(PaneId(1), b"see https://example.com/a for it");
            let (view, vcx) = mount_terminal(session, cx);
            bring_to_front(vcx);
            assert!(view.update_in(vcx, |view, window, cx| view.focus_terminal(window, cx)));
            let on = cell_at(&view, vcx, 0., 10.);
            let beside = cell_at(&view, vcx, 0., 1.);
            let held = Modifiers::secondary_key();
            let underlined = |vcx: &mut gpui::VisualTestContext| {
                vcx.run_until_parked();
                view.read_with(vcx, |view, _| {
                    let pointed = view.grid.borrow().pointed.clone();
                    pointed.map(|(_, address)| address.cells)
                })
            };

            vcx.simulate_mouse_move(on, None, Modifiers::none());
            assert_eq!(underlined(vcx), None, "without the key");
            vcx.simulate_modifiers_change(held);
            assert_eq!(underlined(vcx), Some(vec![(0, 4..25)]), "once it is held");
            vcx.simulate_mouse_move(beside, None, held);
            assert_eq!(underlined(vcx), None, "beside the address");
            vcx.simulate_mouse_move(on, None, held);
            assert_eq!(underlined(vcx), Some(vec![(0, 4..25)]), "back on it");
            vcx.simulate_modifiers_change(Modifiers::none());
            assert_eq!(underlined(vcx), None, "once the key is let go");
        }

        #[gpui::test]
        fn mouse_drag_selection_and_copy_puts_selected_cells_on_clipboard(cx: &mut TestAppContext) {
            let backend = TestBackend::with_text(PaneId(1), b"hello world");
            let (view, vcx) = mount_terminal(Arc::clone(&backend), cx);
            vcx.write_to_clipboard(ClipboardItem::new_string(String::new()));

            let (start, end) = view.read_with(vcx, |term, _| {
                let grid = term.grid.borrow();
                let bounds = grid.bounds.expect("terminal painted with bounds");
                let cell = grid.cell;
                let y = bounds.origin.y + cell.height * 0.5;
                (
                    point(bounds.origin.x + cell.width * 0.2, y),
                    point(bounds.origin.x + cell.width * 4.8, y),
                )
            });

            vcx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
            vcx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
            vcx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
            vcx.refresh().unwrap();

            let copy_chord = if cfg!(target_os = "macos") {
                "cmd-c"
            } else {
                "ctrl-shift-c"
            };
            vcx.simulate_keystrokes(copy_chord);
            vcx.run_until_parked();

            assert_eq!(
                vcx.read_from_clipboard().and_then(|item| item.text()),
                Some("hello".into())
            );

            // Omarchy's universal copy arrives as Ctrl+Insert.
            if !cfg!(target_os = "macos") {
                vcx.write_to_clipboard(ClipboardItem::new_string(String::new()));
                vcx.simulate_keystrokes("ctrl-insert");
                vcx.run_until_parked();
                assert_eq!(
                    vcx.read_from_clipboard().and_then(|item| item.text()),
                    Some("hello".into())
                );
            }
        }

        /// Whether the place is in sight is for the session's worker to say, which
        /// knows of the steps before. The last screen of an ended one can't scroll,
        /// so there the bar would cover its first row.
        #[gpui::test]
        fn a_search_answers_only_from_the_history_it_was_asked_of(cx: &mut TestAppContext) {
            let printed = |cols| {
                let mut terminal = agent_interface_term::Terminal::new(cols, 10, 1000).unwrap();
                let output = "hay\r\n".repeat(30) + "first\r\n" + &"hay\r\n".repeat(8);
                terminal.write(output.as_bytes());
                let mut screen = Screen::default();
                terminal.read_screen(&mut screen).unwrap();
                (terminal, screen)
            };
            let rows_of = |cols| {
                let (mut terminal, mut screen) = printed(cols);
                let rows = screen.first()..screen.end();
                terminal.read_rows(rows, &mut screen).unwrap();
                Some(screen)
            };
            let backend = TestBackend::with_text(PaneId(1), b"");
            let pending = backend.pending.lock().unwrap().take();
            let screens = vec![(PaneId(1), printed(40).1)];
            *backend.pending.lock().unwrap() = pending.map(|update| Update { screens, ..update });
            let (view, vcx) = mount_terminal(Arc::clone(&backend), cx);
            let mut ask = |rows: Option<Screen>, ends: bool| {
                *backend.rows.lock().unwrap() = rows;
                let found = view.update(vcx, |view, cx| {
                    view.find("first", find::Step::Here, px(20.), cx)
                });
                backend.finished.fetch_or(ends, Ordering::AcqRel);
                vcx.run_until_parked();
                futures::FutureExt::now_or_never(found).unwrap()
            };
            let narrower = ask(rows_of(30), false);
            assert_eq!(narrower, None, "wrapped for another width");

            let mut first = find::Found {
                places: 1,
                shown: 1,
                covered: false,
            };
            assert_eq!(ask(rows_of(40), false), Some(first));
            let (_, sent) = backend.wait_sent(1).remove(0);
            let Input::Scroll(Scroll::Show { row, end, .. }) = sent else {
                panic!("{sent:?}");
            };
            assert_eq!((row, end), (30, 31));

            assert_eq!(ask(rows_of(40), true), None, "ended meanwhile");
            first.covered = true;
            assert_eq!(ask(None, false), Some(first));

            // Drawn up, as over the card of a stopped agent, or cut at the right.
            for lifts in [true, false] {
                let found = view.update(vcx, |view, cx| {
                    let mut grid = view.grid.borrow_mut();
                    if lifts {
                        grid.lifted = grid.cell.height;
                    } else {
                        // To the middle of the word.
                        let width = grid.cell.width * 3.;
                        grid.bounds.as_mut().unwrap().size.width = width;
                    }
                    drop(grid);
                    view.find("first", find::Step::Here, px(20.), cx)
                });
                vcx.run_until_parked();
                let found = futures::FutureExt::now_or_never(found).unwrap();
                assert_eq!(found, Some(find::Found::default()), "lifts: {lifts}");
            }
        }

        /// Nothing is typed into an ended session, so only a press says which pane of
        /// a split is meant.
        #[gpui::test]
        fn an_ended_split_is_searched_where_it_was_pressed(cx: &mut TestAppContext) {
            let backend = TestBackend::with_text(PaneId(1), b"above");
            let mut below = TestBackend::with_text(PaneId(2), b"below")
                .take_update()
                .unwrap();
            below.layout[0].top = 10;
            if let Some(update) = backend.pending.lock().unwrap().as_mut() {
                update.layout.append(&mut below.layout);
                update.screens.append(&mut below.screens);
            }
            let (view, vcx) = mount_terminal(Arc::clone(&backend), cx);
            view.update_in(vcx, |view, window, cx| view.focus_terminal(window, cx));
            backend.finished.store(true, Ordering::Release);
            for (row, text, elsewhere) in [(10., "below", "above"), (0., "above", "below")] {
                let pressed = cell_at(&view, vcx, row, 20.);
                vcx.simulate_click(pressed, Modifiers::none());
                // One that is not there takes the selection away.
                for (sought, places) in [(text, 1), (elsewhere, 0), (text, 1)] {
                    let found = view.update(vcx, |view, cx| {
                        view.find(sought, find::Step::Here, px(0.), cx)
                    });
                    vcx.run_until_parked();
                    let found = futures::FutureExt::now_or_never(found).unwrap();
                    let found = found.map(|found| found.places);
                    assert_eq!(found, Some(places), "{sought} after a press on {text}");
                }
            }
        }

        /// The search is asked while the screen is as it is, and answered later.
        #[gpui::test]
        fn what_is_selected_during_a_search_stays(cx: &mut TestAppContext) {
            let backend = TestBackend::with_text(PaneId(1), b"first second");
            let (view, vcx) = mount_terminal(backend, cx);
            for (selected, stays) in [(false, false), (true, true)] {
                let found = view.update(vcx, |view, cx| {
                    let word = |col| {
                        let grid = view.grid.borrow();
                        Selection::new(PaneId(1), &grid.screens[&PaneId(1)], 0, col, 2)
                    };
                    let (before, meanwhile) = (word(0), word(7));
                    view.grid.borrow_mut().selection = Some(before);
                    let found = view.find("third", find::Step::Here, px(0.), cx);
                    if selected {
                        view.grid.borrow_mut().selection = Some(meanwhile);
                    }
                    found
                });
                vcx.run_until_parked();
                assert_eq!(
                    futures::FutureExt::now_or_never(found).unwrap().is_none(),
                    stays
                );
                view.read_with(vcx, |view, _| {
                    assert_eq!(view.grid.borrow().selection.is_some(), stays)
                });
            }
            let nothing = view.update(vcx, |view, cx| view.find("", find::Step::Above, px(0.), cx));
            vcx.run_until_parked();
            assert_eq!(futures::FutureExt::now_or_never(nothing), Some(None));
            view.read_with(vcx, |view, _| {
                assert!(view.grid.borrow().selection.is_some())
            });
        }

        #[gpui::test]
        fn escape_clears_active_selection_without_sending_escape_to_backend(
            cx: &mut TestAppContext,
        ) {
            let backend = TestBackend::with_text(PaneId(1), b"hello world");
            let (view, vcx) = mount_terminal(Arc::clone(&backend), cx);

            let (start, end) = view.read_with(vcx, |term, _| {
                let grid = term.grid.borrow();
                let bounds = grid.bounds.expect("terminal painted with bounds");
                let cell = grid.cell;
                let y = bounds.origin.y + cell.height * 0.5;
                (
                    point(bounds.origin.x + cell.width * 0.2, y),
                    point(bounds.origin.x + cell.width * 4.8, y),
                )
            });

            vcx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
            vcx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
            vcx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
            vcx.refresh().unwrap();
            assert!(view.read_with(vcx, |term, _| {
                term.grid
                    .borrow()
                    .selection
                    .as_ref()
                    .is_some_and(|sel| !sel.is_empty())
            }));

            // Escape clears the selection and is consumed; a following sentinel
            // key proves Escape itself was never queued to the backend.
            vcx.simulate_keystrokes("escape x");
            vcx.refresh().unwrap();
            assert!(view.read_with(vcx, |term, _| term.grid.borrow().selection.is_none()));
            let sent = backend.wait_sent(1);
            assert_eq!(sent.len(), 1);
            assert!(matches!(
                &sent[0].1,
                Input::Key(KeyPress { key, text, .. }) if key == "x" && text.as_deref() == Some("x")
            ));
        }

        #[gpui::test]
        fn drop_files_targets_hovered_pane_else_the_pane_typed_in(cx: &mut TestAppContext) {
            crate::desktop::tests::allow_external_wakes(cx);
            let left_pane = PaneId(1);
            let right_pane = PaneId(2);
            let mut left_term = agent_interface_term::Terminal::new(20, 10, 0).unwrap();
            left_term.write(b"left$ ");
            let mut left_screen = Screen::default();
            left_term.read_screen(&mut left_screen).unwrap();
            let mut right_term = agent_interface_term::Terminal::new(20, 10, 0).unwrap();
            right_term.write(b"right$ ");
            let mut right_screen = Screen::default();
            right_term.read_screen(&mut right_screen).unwrap();
            let layout = vec![
                PaneLayout {
                    id: left_pane,
                    left: 0,
                    top: 0,
                    cols: 20,
                    rows: 10,
                },
                PaneLayout {
                    id: right_pane,
                    left: 20,
                    top: 0,
                    cols: 20,
                    rows: 10,
                },
            ];
            let backend = Arc::new(TestBackend {
                pending: Mutex::new(Some(Update {
                    layout: layout.clone(),
                    screens: vec![(left_pane, left_screen), (right_pane, right_screen)],
                })),
                sent: Mutex::new(Vec::new()),
                sent_cv: Condvar::new(),
                refuses: Mutex::new(None),
                visible: Mutex::new(Vec::new()),
                sizes: Mutex::new(Vec::new()),
                ignore_size_calls: AtomicUsize::new(0),
                closed: AtomicBool::new(false),
                finished: AtomicBool::new(false),
                failure: Mutex::new(None),
                rows: Mutex::new(None),
            });
            let (_wake_tx, wake_rx) = futures::channel::mpsc::unbounded();
            let backend_for_view = Arc::clone(&backend);
            let (view, vcx) = cx.add_window_view(move |_, cx| {
                TerminalView::embedded(
                    backend_for_view,
                    layout,
                    left_pane,
                    test_appearance(),
                    wake_rx,
                    cx,
                )
            });
            vcx.refresh().unwrap();
            vcx.run_until_parked();

            // Focus stays on the left pane while pointer hovers outside, then over the right pane.
            view.update_in(vcx, |term, window, cx| term.focus_terminal(window, cx));
            vcx.refresh().unwrap();

            let (outside, inside_right) = view.read_with(vcx, |term, _| {
                let grid = term.grid.borrow();
                let bounds = grid.bounds.expect("terminal painted with bounds");
                (
                    point(
                        bounds.origin.x + bounds.size.width + px(20.0),
                        bounds.origin.y + bounds.size.height + px(20.0),
                    ),
                    point(
                        bounds.origin.x + grid.cell.width * 22.0,
                        bounds.origin.y + grid.cell.height * 0.5,
                    ),
                )
            });

            // Let go beside every pane, as on the inset or a divider, it goes
            // to the focused left pane, the one typed in.
            let beside = ExternalPaths([PathBuf::from("/tmp/outside.txt")].into_iter().collect());
            vcx.simulate_mouse_move(outside, None, Modifiers::none());
            view.update_in(vcx, |term, window, cx| {
                term.drop_files(&beside, window, cx);
            });
            let sent = backend.wait_sent(1);
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0].0, left_pane);
            assert!(matches!(
                &sent[0].1,
                Input::Paste(text) if text == "'/tmp/outside.txt'"
            ));

            // Dropping while hovering the unfocused right pane routes the paste to the right pane.
            vcx.simulate_mouse_move(inside_right, None, Modifiers::none());
            let dropped = ExternalPaths(
                [
                    PathBuf::from("/tmp/plain.txt"),
                    PathBuf::from("/tmp/my file's.txt"),
                ]
                .into_iter()
                .collect(),
            );
            view.update_in(vcx, |term, window, cx| {
                term.drop_files(&dropped, window, cx);
            });

            let sent = backend.wait_sent(2);
            assert_eq!(sent.len(), 2);
            assert_eq!(sent[1].0, right_pane);
            assert!(matches!(
                &sent[1].1,
                Input::Paste(text) if text == "'/tmp/plain.txt' '/tmp/my file'\\''s.txt'"
            ));

            // Over a pane laid out but not drawn yet, it goes to no pane.
            view.update(vcx, |term, _| {
                term.grid.borrow_mut().screens.remove(&right_pane);
            });
            let pasted = view.update_in(vcx, |term, window, cx| {
                term.place_at_pointer("x".into(), false, window, cx)
            });
            assert!(!pasted);
            assert_eq!(backend.sent.lock().unwrap().len(), 2);
        }

        #[gpui::test]
        fn hide_and_show_toggle_backend_visibility_and_release_size_contribution(
            cx: &mut TestAppContext,
        ) {
            let backend = TestBackend::with_text(PaneId(1), b"ready");
            let (view, vcx) = mount_terminal(Arc::clone(&backend), cx);
            assert!(!backend.sizes.lock().unwrap().is_empty());
            assert!(view.read_with(vcx, |term, _| term.needs_hide()));

            view.update_in(vcx, |term, _, cx| {
                term.hide(cx);
                assert!(!term.needs_hide());
            });

            assert_eq!(*backend.visible.lock().unwrap(), vec![false]);
            assert_eq!(backend.ignore_size_calls.load(Ordering::Relaxed), 1);

            view.update_in(vcx, |term, _, cx| term.show(cx));
            vcx.refresh().unwrap();
            assert_eq!(*backend.visible.lock().unwrap(), vec![false, true]);
            assert!(view.read_with(vcx, |term, _| term.needs_hide()));
            assert!(
                backend.sizes.lock().unwrap().len() >= 2,
                "repainting after hide+show re-declares size to the backend"
            );
        }

        #[gpui::test]
        fn a_view_in_use_takes_its_size_back_from_another_client_once(cx: &mut TestAppContext) {
            let pane = PaneId(1);
            let backend = TestBackend::with_text(pane, b"ready");
            let (view, vcx) = mount_terminal(Arc::clone(&backend), cx);
            let own = *backend.sizes.lock().unwrap().last().unwrap();
            let given = |(cols, rows): (u16, u16), vcx: &mut gpui::VisualTestContext| {
                *backend.pending.lock().unwrap() = Some(Update {
                    layout: vec![PaneLayout {
                        id: pane,
                        left: 0,
                        top: 0,
                        cols,
                        rows,
                    }],
                    screens: Vec::new(),
                });
                view.update_in(vcx, |view, _, cx| view.refresh_connection(cx));
                vcx.refresh().unwrap();
                vcx.run_until_parked();
                backend.sizes.lock().unwrap().clear();
            };
            let used = |vcx: &mut gpui::VisualTestContext| {
                let at = view.read_with(vcx, |view, _| {
                    view.grid_bounds_and_cell().unwrap().0.center()
                });
                vcx.simulate_click(at, Modifiers::default());
                // Until then it could be the first half of a double click.
                vcx.executor().advance_clock(Duration::from_secs(1));
                vcx.run_until_parked();
                vcx.refresh().unwrap();
                vcx.run_until_parked();
                std::mem::take(&mut *backend.sizes.lock().unwrap())
            };
            // Its own size: using it asks for nothing.
            given(own, vcx);
            assert_eq!(used(vcx), []);
            // Another client makes it small: the first use takes it back, and
            // where that changes nothing the next one leaves it.
            given((20, 5), vcx);
            assert_eq!(used(vcx), [own]);
            view.update(vcx, |view, _| {
                let mut grid = view.grid.borrow_mut();
                assert!(grid.asked_back.is_some());
                // However long this test took to get here.
                grid.asked_back = Some(Instant::now());
            });
            assert_eq!(used(vcx), []);
            // Later it asks again: the other client may have taken the size
            // back before this view heard that it had it.
            let earlier = std::time::Instant::now().checked_sub(Duration::from_secs(1));
            view.update(vcx, |view, _| view.grid.borrow_mut().asked_back = earlier);
            assert_eq!(used(vcx), [own]);
            // Taken back, then made as small again.
            given(own, vcx);
            given((20, 5), vcx);
            assert_eq!(used(vcx), [own]);
        }

        #[gpui::test]
        fn selecting_text_leaves_the_size_that_another_client_gave(cx: &mut TestAppContext) {
            let backend = TestBackend::with_text(PaneId(1), b"hello world");
            let (view, vcx) = mount_terminal(Arc::clone(&backend), cx);
            let own = *backend.sizes.lock().unwrap().last().unwrap();
            let (start, end, elsewhere) = view.read_with(vcx, |view, _| {
                let grid = view.grid.borrow();
                assert_ne!(grid.session_size(), own, "the session has another size");
                let origin = grid.bounds.unwrap().origin;
                let y = origin.y + grid.cell.height * 0.5;
                let at = |cells: f32| point(origin.x + grid.cell.width * cells, y);
                (at(0.2), at(4.8), at(20.5))
            });
            backend.sizes.lock().unwrap().clear();
            let asked = |vcx: &mut gpui::VisualTestContext| {
                vcx.executor().advance_clock(Duration::from_secs(1));
                vcx.run_until_parked();
                vcx.refresh().unwrap();
                vcx.run_until_parked();
                std::mem::take(&mut *backend.sizes.lock().unwrap())
            };
            vcx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
            vcx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
            vcx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
            assert_eq!(asked(vcx), []);
            // Nor does coming back to the window, to copy it.
            vcx.deactivate_window();
            vcx.update(|window, _| window.activate_window());
            assert_eq!(asked(vcx), []);
            // The next click clears it. With another window in front at once,
            // the size is that one's, until this one comes back.
            vcx.simulate_click(elsewhere, Modifiers::none());
            vcx.deactivate_window();
            assert_eq!(asked(vcx), []);
            vcx.update(|window, _| window.activate_window());
            assert_eq!(asked(vcx), [own]);
        }

        #[gpui::test]
        fn a_click_a_program_takes_takes_the_size_back_too(cx: &mut TestAppContext) {
            let backend = TestBackend::with_text(PaneId(1), b"\x1b[?1000h\x1b[?1006hready");
            let (view, vcx) = mount_terminal(Arc::clone(&backend), cx);
            let own = *backend.sizes.lock().unwrap().last().unwrap();
            let at = view.read_with(vcx, |view, _| {
                let grid = view.grid.borrow();
                assert!(grid.screens[&PaneId(1)].mouse_input());
                assert_ne!(grid.session_size(), own, "the session has another size");
                let origin = grid.bounds.unwrap().origin;
                point(
                    origin.x + grid.cell.width * 2.5,
                    origin.y + grid.cell.height * 0.5,
                )
            });
            backend.sizes.lock().unwrap().clear();
            vcx.simulate_click(at, Modifiers::none());
            let sent = backend.wait_sent(2);
            assert!(matches!(
                sent[..],
                [
                    (_, Input::Mouse(_, MouseAction::Press(Button::Left))),
                    (_, Input::Mouse(_, MouseAction::Release(Button::Left))),
                ]
            ));
            vcx.executor().advance_clock(Duration::from_secs(1));
            vcx.run_until_parked();
            vcx.refresh().unwrap();
            vcx.run_until_parked();
            assert_eq!(*backend.sizes.lock().unwrap(), [own]);
        }

        #[gpui::test]
        fn the_first_half_of_a_double_click_leaves_the_size(cx: &mut TestAppContext) {
            let backend = TestBackend::with_text(PaneId(1), b"hello world");
            let (view, vcx) = mount_terminal(Arc::clone(&backend), cx);
            let at = view.read_with(vcx, |view, _| {
                let grid = view.grid.borrow();
                let origin = grid.bounds.unwrap().origin;
                point(
                    origin.x + grid.cell.width * 2.5,
                    origin.y + grid.cell.height * 0.5,
                )
            });
            backend.sizes.lock().unwrap().clear();
            // Shortly after another click.
            vcx.simulate_click(at, Modifiers::none());
            vcx.executor().advance_clock(Duration::from_millis(400));
            for click_count in [1, 2] {
                vcx.simulate_event(gpui::MouseDownEvent {
                    position: at,
                    button: MouseButton::Left,
                    click_count,
                    ..Default::default()
                });
                vcx.simulate_event(gpui::MouseUpEvent {
                    position: at,
                    button: MouseButton::Left,
                    click_count,
                    ..Default::default()
                });
                vcx.executor().advance_clock(Duration::from_millis(150));
                vcx.run_until_parked();
                vcx.refresh().unwrap();
            }
            vcx.executor().advance_clock(Duration::from_secs(1));
            vcx.run_until_parked();
            vcx.refresh().unwrap();
            // The word stays selected, as no new size clears it.
            assert_eq!(*backend.sizes.lock().unwrap(), []);
            let selected = view.read_with(vcx, |view, _| {
                let grid = view.grid.borrow();
                grid.selection.as_ref().is_some_and(|word| !word.is_empty())
            });
            assert!(selected);
        }

        #[gpui::test]
        fn the_view_with_the_keys_says_its_size_as_its_window_comes_to_the_front(
            cx: &mut TestAppContext,
        ) {
            let pane = PaneId(1);
            let backend = TestBackend::with_text(pane, b"ready");
            let (view, vcx) = mount_terminal(Arc::clone(&backend), cx);
            let own = *backend.sizes.lock().unwrap().last().unwrap();
            // The window goes behind another one and comes back, holding that
            // the session has this size.
            let returned = |(cols, rows): (u16, u16), vcx: &mut gpui::VisualTestContext| {
                *backend.pending.lock().unwrap() = Some(Update {
                    layout: vec![PaneLayout {
                        id: pane,
                        left: 0,
                        top: 0,
                        cols,
                        rows,
                    }],
                    screens: Vec::new(),
                });
                view.update_in(vcx, |view, _, cx| view.refresh_connection(cx));
                vcx.refresh().unwrap();
                vcx.deactivate_window();
                backend.sizes.lock().unwrap().clear();
                vcx.update(|window, _| window.activate_window());
                vcx.run_until_parked();
                vcx.refresh().unwrap();
                vcx.run_until_parked();
                std::mem::take(&mut *backend.sizes.lock().unwrap())
            };
            // Behind another window it heard nothing of what another client
            // did: the size it holds may be the one from before.
            let focus = view.read_with(vcx, |view, _| view.focus.clone());
            vcx.update(|window, cx| window.focus(&focus, cx));
            assert_eq!(returned(own, vcx), [own]);
            // Another view here has the keys, perhaps one of this session.
            vcx.update(|window, cx| window.blur(cx));
            assert_eq!(returned((20, 5), vcx), []);
        }

        /// How far a ten-row screen holding `text`, in a view 20px taller,
        /// is drawn up with 62px kept clear at its foot; its rows' height;
        /// how far the view is clear of their foot; and the row a selection
        /// dragged above the view reaches.
        fn lifted(text: &'static [u8], cx: &mut TestAppContext) -> (f32, f32, f32, u16) {
            crate::desktop::tests::allow_external_wakes(cx);
            let pane = PaneId(1);
            let backend = TestBackend::with_text(pane, text);
            let layout = vec![PaneLayout {
                id: pane,
                left: 0,
                top: 0,
                cols: 40,
                rows: 10,
            }];
            let (_wake_tx, wake_rx) = futures::channel::mpsc::unbounded();
            let (view, vcx) = cx.add_window_view(move |_, cx| {
                let mut view =
                    TerminalView::embedded(backend, layout, pane, test_appearance(), wake_rx, cx);
                view.hold_size(true, cx);
                view
            });
            vcx.run_until_parked();
            vcx.refresh().unwrap();
            let drawn = |vcx: &mut gpui::VisualTestContext| {
                view.read_with(vcx, |view, _| view.grid_bounds_and_cell().unwrap())
            };
            let cell = drawn(vcx).1.height;
            vcx.simulate_resize(size(px(600.), cell * 10.0 + px(20.)));
            vcx.run_until_parked();
            vcx.refresh().unwrap();
            let (flush, _) = drawn(vcx);
            view.update_in(vcx, |view, _, cx| view.clear_foot(px(62.), cx));
            vcx.refresh().unwrap();
            let (moved, cell) = drawn(vcx);
            let clear = flush.size.height - cell.height * 10.0;
            let above = view.read_with(vcx, |view, _| {
                let grid = view.grid.borrow();
                let at = point(moved.left(), moved.top() - px(100.));
                selection_point(&grid, pane, at, false).unwrap().0
            });
            (
                f32::from(flush.top() - moved.top()),
                f32::from(cell.height),
                f32::from(clear),
                above,
            )
        }

        #[gpui::test]
        fn a_screen_is_drawn_up_by_whole_rows_only_as_far_as_its_text_reaches_its_foot(
            cx: &mut TestAppContext,
        ) {
            // Its text ends at the top: it stays where it is.
            let (lift, _, _, above) = lifted(b"ready", cx);
            assert_eq!((lift, above), (0.0, 0));
            // Its text ends on the last row: up by the fewest whole rows that
            // end it 62px clear of the foot.
            let (lift, row, clear, above) = lifted(b"ready\x1b[10;1Hend", cx);
            let rows = lift / row;
            assert!(
                lift > 0.0 && (rows - rows.round()).abs() < 1e-3,
                "{lift} by {row}"
            );
            // A selection dragged above it stops at the first row in sight.
            assert_eq!(f32::from(above), rows.round());
            assert!(clear + lift >= 62.0 - 1e-3, "{lift} {clear}");
            assert!(clear + lift - row < 62.0, "{lift} {clear}");
        }

        #[gpui::test]
        fn a_message_over_the_grid_reads_and_stands_in_from_the_edge(cx: &mut TestAppContext) {
            let (view, vcx) = mount_terminal(TestBackend::with_text(PaneId(1), b"ready"), cx);
            view.update(vcx, |view, cx| {
                view.input_rejection = Some("Click was not sent".into());
                cx.notify();
            });
            vcx.refresh().unwrap();
            let words = vcx.debug_bounds("terminal-message-words").unwrap();
            assert_eq!(words.left(), px(SIDE_INSET));

            // Dark's white is farther from its red than the ground is, yet
            // has 3.7:1 on it, and the ground 4.7:1.
            let mut dark = test_appearance();
            dark.palette[1] = gpui::rgb(0xcc6666);
            dark.background = gpui::rgb(0x18191d);
            dark.foreground = gpui::rgb(0xffffff);
            assert_eq!(dark.alert(), (dark.palette[1], dark.background));
        }

        /// In six themes neither the terminal's ground nor its text reads on its
        /// red. In the others a message is drawn as it was.
        #[test]
        fn a_message_on_the_terminals_red_is_moved_only_where_it_must() {
            use crate::desktop::{
                reads::contrast,
                terminal_appearance,
                themes::{BUNDLED, resolve},
            };
            const MOVED: [&str; 6] = [
                "nord",
                "one-dark",
                "solarized-dark",
                "gruvbox-dark",
                "solarized-light",
                "one-light",
            ];
            let themes = ["dark", "light"].into_iter();
            for id in themes.chain(BUNDLED.iter().map(|(id, _)| *id)) {
                let theme = terminal_appearance(&resolve(id).unwrap());
                let (red, words) = theme.alert();
                if id == "one-light" {
                    // The end of its side, with 3.67:1.
                    assert_eq!(words, gpui::rgb(0xffffff));
                } else {
                    assert!(contrast(words, red) >= 4.5, "{id}");
                }
                let (ground, text) = (theme.background, theme.foreground);
                let own = if contrast(ground, red) >= contrast(text, red) {
                    ground
                } else {
                    text
                };
                assert_eq!(words != own, MOVED.contains(&id), "{id}");
            }
        }

        /// Files on their way are work, no error. What went wrong meanwhile is one
        /// and is said first.
        #[gpui::test]
        fn only_what_went_wrong_is_said_on_the_terminals_red(cx: &mut TestAppContext) {
            let (view, vcx) = mount_terminal(TestBackend::with_text(PaneId(1), b"$ "), cx);
            let red = gpui::rgb(0xcc6666);
            view.update(vcx, |view, _| {
                view.grid.borrow_mut().appearance.palette[1] = red;
            });
            for (transferring, error, alarms) in [
                (true, None, false),
                (true, Some(remote::NOT_SENT), true),
                (true, Some("The note was not dropped."), true),
                (false, Some(remote::NOT_SENT), true),
            ] {
                view.update(vcx, |view, cx| {
                    view.transferring = transferring;
                    view.input_error = error.map(Into::into);
                    cx.notify();
                });
                vcx.refresh().unwrap();
                let words = vcx.debug_bounds("terminal-message-words").unwrap();
                let on_red = vcx.update(|window, _| {
                    let at = words.center().scale(window.scale_factor());
                    window.painted_quads().iter().any(|quad| {
                        quad.bounds.contains(&at) && quad.background.as_solid() == Some(red.into())
                    })
                });
                assert_eq!(on_red, alarms, "{transferring} {error:?}");
                let message = view.read_with(vcx, |view, _| view.message()).unwrap();
                assert!(
                    message.starts_with(error.unwrap_or(SENDING_FILES)),
                    "{message}"
                );
            }
        }

        #[gpui::test]
        fn an_ended_sessions_text_stays_readable_in_a_smaller_view(cx: &mut TestAppContext) {
            // Text on the first and the last of its ten rows.
            let backend = TestBackend::with_text(PaneId(1), b"first\x1b[10;1Hlast");
            let (view, vcx) = mount_terminal(Arc::clone(&backend), cx);
            let full = view.read_with(vcx, |view, _| view.grid.borrow().original_cell);
            // How many rows it is drawn up, and the scale of its cells, in a
            // view `cols` by `rows` of the unscaled ones.
            let drawn = |vcx: &mut gpui::VisualTestContext, cols: f32, rows: f32| {
                let width = full.width * cols + px(2.0 * SIDE_INSET);
                vcx.simulate_resize(size(width, full.height * rows));
                vcx.run_until_parked();
                vcx.refresh().unwrap();
                view.read_with(vcx, |view, _| {
                    let grid = view.grid.borrow();
                    let part = |cell: Pixels, full: Pixels| f32::from(cell) / f32::from(full);
                    (
                        part(grid.lifted, grid.cell.height),
                        part(grid.cell.width, full.width),
                    )
                })
            };
            let near = |drawn: (f32, f32), up: f32, scale: f32| {
                let off = (drawn.0 - up).abs().max((drawn.1 - scale).abs());
                assert!(off < 0.01, "{drawn:?}, not {up} rows up at {scale}");
            };
            // While it lives, all of it shows until tmux takes the new size.
            near(drawn(vcx, 20.0, 10.0), 0.0, 0.5);
            near(drawn(vcx, 40.0, 5.0), 0.0, 0.5);
            backend.closed.store(true, Ordering::Release);
            backend.finished.store(true, Ordering::Release);
            view.update(vcx, |_, cx| cx.notify());
            // Then it shrinks a little, and is cut from there on.
            near(drawn(vcx, 36.0, 10.0), 0.0, 0.9);
            near(drawn(vcx, 20.0, 10.0), 0.0, 0.8);
            // A lower view keeps its last line in sight.
            near(drawn(vcx, 20.0, 5.0), 4.0, 0.8);
            near(drawn(vcx, 40.0, 5.0), 5.0, 1.0);
            // A double click there selects its word.
            let last = point(px(SIDE_INSET) + full.width * 1.5, full.height * 4.5);
            vcx.simulate_event(gpui::MouseDownEvent {
                button: MouseButton::Left,
                position: last,
                modifiers: Modifiers::none(),
                click_count: 2,
                first_mouse: false,
            });
            view.read_with(vcx, |view, _| {
                let grid = view.grid.borrow();
                let selection = grid.selection.as_ref().expect("the click finds the pane");
                assert_eq!(selection.text(&grid.screens[&selection.pane]), "last");
            });
            near(drawn(vcx, 40.0, 10.0), 0.0, 1.0);
        }

        #[gpui::test]
        fn hold_size_defers_backend_resizes_until_released(cx: &mut TestAppContext) {
            crate::desktop::tests::allow_external_wakes(cx);
            let backend = TestBackend::with_text(PaneId(1), b"ready");
            let pane = PaneId(1);
            let layout = vec![PaneLayout {
                id: pane,
                left: 0,
                top: 0,
                cols: 40,
                rows: 10,
            }];
            let (_wake_tx, wake_rx) = futures::channel::mpsc::unbounded();
            let backend_for_view = Arc::clone(&backend);
            let (view, vcx) = cx.add_window_view(move |_, cx| {
                let mut view = TerminalView::embedded(
                    backend_for_view,
                    layout,
                    pane,
                    test_appearance(),
                    wake_rx,
                    cx,
                );
                view.hold_size(true, cx);
                view
            });
            vcx.refresh().unwrap();
            vcx.run_until_parked();

            assert!(
                backend.sizes.lock().unwrap().is_empty(),
                "hold_size(true) must defer set_size during paint"
            );

            view.update_in(vcx, |term, _, cx| term.hold_size(false, cx));
            vcx.refresh().unwrap();
            vcx.run_until_parked();

            let sizes = backend.sizes.lock().unwrap().clone();
            assert_eq!(sizes.len(), 1);
            assert!(sizes[0].0 > 0 && sizes[0].1 > 0);
        }

        #[test]
        fn painted_banner_honours_quiet_end_and_keeps_local_rejections() {
            assert_eq!(
                painted(
                    None,
                    Some("broken pipe"),
                    false,
                    || true,
                    || true,
                    || Some("connection lost".into()),
                )
                .as_deref(),
                Some("broken pipe")
            );
            assert_eq!(
                painted(
                    None,
                    Some("broken pipe"),
                    true,
                    || true,
                    || true,
                    || Some("connection lost".into()),
                ),
                None
            );
            for error in ["broken pipe", crate::panes::NOTE_WOULD_RUN] {
                assert_eq!(
                    painted(
                        Some("terminal queue is busy"),
                        Some(error),
                        true,
                        || true,
                        || true,
                        || Some("connection lost".into()),
                    )
                    .as_deref(),
                    Some("terminal queue is busy")
                );
            }
        }

        #[test]
        fn unsent_input_is_said_while_the_end_is_quiet() {
            for said in [remote::NOT_SENT, remote::SENT_IN_PART] {
                let failure = || Some("connection lost".into());
                let shown = painted(None, Some(said), true, || true, || true, failure);
                assert_eq!(shown.as_deref(), Some(said));
            }
        }

        #[gpui::test]
        fn paint_cache_reuses_unchanged_rows_and_invalidates_on_changes(cx: &mut TestAppContext) {
            let pane = PaneId(1);
            let mut term = agent_interface_term::Terminal::new(40, 10, 0).unwrap();
            term.write(b"\x1b[1;1HRow0\x1b[2;1HRow1\x1b[3;1HRow2\x1b[1;5H");
            let mut screen = Screen::default();
            term.read_screen(&mut screen).unwrap();
            let layout = vec![PaneLayout {
                id: pane,
                left: 0,
                top: 0,
                cols: 40,
                rows: 10,
            }];
            let backend = Arc::new(TestBackend {
                pending: Mutex::new(Some(Update {
                    layout: layout.clone(),
                    screens: vec![(pane, screen.clone())],
                })),
                sent: Mutex::new(Vec::new()),
                sent_cv: Condvar::new(),
                refuses: Mutex::new(None),
                visible: Mutex::new(Vec::new()),
                sizes: Mutex::new(Vec::new()),
                ignore_size_calls: AtomicUsize::new(0),
                closed: AtomicBool::new(false),
                finished: AtomicBool::new(false),
                failure: Mutex::new(None),
                rows: Mutex::new(None),
            });
            let (view, vcx) = mount_terminal(Arc::clone(&backend), cx);

            let reset_stats = |view: &gpui::Entity<TerminalView>,
                               vcx: &mut gpui::VisualTestContext| {
                view.read_with(vcx, |t, _| {
                    let mut grid = t.grid.borrow_mut();
                    let stats = (grid.paint_cache.hits, grid.paint_cache.misses);
                    grid.paint_cache.hits = 0;
                    grid.paint_cache.misses = 0;
                    stats
                })
            };

            // Initial mount painted all 10 rows as misses (with no hits yet or only subsequent hits).
            let (_, initial_misses) = reset_stats(&view, vcx);
            assert_eq!(initial_misses, 10);

            // Idle repaint hits every row with zero misses.
            view.update(vcx, |_, cx| cx.notify());
            vcx.refresh().unwrap();
            assert_eq!(reset_stats(&view, vcx), (10, 0));

            // Single-row edit on row 0: only row 0 misses, rows 1..10 hit.
            term.write(b"\x1b[1;5HX");
            term.read_screen(&mut screen).unwrap();
            *backend.pending.lock().unwrap() = Some(Update {
                layout: layout.clone(),
                screens: vec![(pane, screen.clone())],
            });
            view.update(vcx, |_, cx| cx.notify());
            vcx.refresh().unwrap();
            assert_eq!(reset_stats(&view, vcx), (9, 1));

            // Cursor-only move from row 0 to row 3: only old and new cursor rows miss.
            term.write(b"\x1b[4;10H");
            term.read_screen(&mut screen).unwrap();
            *backend.pending.lock().unwrap() = Some(Update {
                layout: layout.clone(),
                screens: vec![(pane, screen.clone())],
            });
            view.update(vcx, |_, cx| cx.notify());
            vcx.refresh().unwrap();
            assert_eq!(reset_stats(&view, vcx), (8, 2));

            // Selection across row 1 only invalidates row 1 (leaving the other 9 cached).
            let (start, end) = view.read_with(vcx, |t, _| {
                let grid = t.grid.borrow();
                let bounds = grid.bounds.unwrap();
                let y = bounds.origin.y + grid.cell.height * 1.5;
                (
                    point(bounds.origin.x + grid.cell.width * 0.2, y),
                    point(bounds.origin.x + grid.cell.width * 3.8, y),
                )
            });
            vcx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
            vcx.refresh().unwrap();
            let _ = reset_stats(&view, vcx);
            vcx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
            vcx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
            vcx.refresh().unwrap();
            let (sel_hits, sel_misses) = reset_stats(&view, vcx);
            assert!(
                sel_misses == 1 && sel_hits >= 9,
                "selection on row 1 should invalidate only row 1 (hits={sel_hits}, misses={sel_misses})"
            );
            view.read_with(vcx, |t, _| {
                let grid = t.grid.borrow();
                let selection_color: Hsla = grid.appearance.selection.into();
                let rows = &grid.paint_cache.panes[&pane];
                let row1 = rows[1].as_ref().expect("row 1 cached");
                assert!(
                    row1.bg_runs.iter().any(|bg| bg.color == selection_color),
                    "row 1 cached backgrounds should include the selection highlight"
                );
                let row0 = rows[0].as_ref().expect("row 0 cached");
                assert!(
                    row0.bg_runs.iter().all(|bg| bg.color != selection_color),
                    "unselected row 0 should not carry a selection highlight"
                );
            });
            view.update(vcx, |_, cx| cx.notify());
            vcx.refresh().unwrap();
            assert_eq!(reset_stats(&view, vcx), (10, 0));

            // Hiding releases cached shaped lines and AccessKit nodes; check before
            // the test harness's still-mounted root window repaints on notify.
            view.update(vcx, |t, cx| {
                t.hide(cx);
                let grid = t.grid.borrow();
                assert!(grid.paint_cache.panes.is_empty());
                assert!(grid.a11y_cache.is_empty());
            });
            let _ = reset_stats(&view, vcx);
            view.update(vcx, |t, cx| {
                t.grid.borrow_mut().paint_cache.clear();
                t.show(cx);
            });
            vcx.refresh().unwrap();
            assert_eq!(reset_stats(&view, vcx), (0, 10));

            // Appearance change invalidates the entire paint cache.
            let mut next_appearance = test_appearance();
            next_appearance.foreground = Rgba {
                r: 0.2,
                g: 0.8,
                b: 0.4,
                a: 1.0,
            };
            view.update(vcx, |t, cx| t.set_appearance(&next_appearance, cx));
            vcx.refresh().unwrap();
            assert_eq!(reset_stats(&view, vcx), (0, 10));

            // Manually constructed screens (row_generation == 0) never hit cache.
            let mut manual = Screen::default();
            manual.clear(40, 10);
            manual.push("A", Width::Narrow, Style::default());
            *backend.pending.lock().unwrap() = Some(Update {
                layout: layout.clone(),
                screens: vec![(pane, manual)],
            });
            view.update(vcx, |_, cx| cx.notify());
            vcx.refresh().unwrap();
            assert_eq!(reset_stats(&view, vcx), (0, 10));
            view.update(vcx, |_, cx| cx.notify());
            vcx.refresh().unwrap();
            assert_eq!(reset_stats(&view, vcx), (0, 10));

            // Removing a pane from layout prunes both caches.
            *backend.pending.lock().unwrap() = Some(Update {
                layout: Vec::new(),
                screens: Vec::new(),
            });
            view.update(vcx, |_, cx| cx.notify());
            vcx.refresh().unwrap();
            view.read_with(vcx, |t, _| {
                let grid = t.grid.borrow();
                assert!(grid.paint_cache.panes.is_empty());
                assert!(grid.a11y_cache.is_empty());
            });
        }
    }
}
