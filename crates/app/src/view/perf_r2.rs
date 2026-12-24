//! Headless `--release` performance microbenchmarks for terminal painting
//! (`Grid::paint`) and accessibility tree generation (`accessibility::terminal`).
//!
//! Run on a quiet host with:
//! `cargo test --release -p agent-interface-app --lib -- --ignored --nocapture view::perf_r2`

use std::hint::black_box;
use std::io;
use std::ops::Range;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use agent_interface_term::{Screen, Terminal, input::Input};
use agent_interface_tmux::control::PaneId;
use gpui::{Rgba, TestAppContext, accesskit::Rect};

use super::{Appearance, Backend, InputReservation, TerminalView, accessibility};
use crate::panes::{PaneLayout, Update};

mod missing;

struct BenchBackend {
    pending: Mutex<Option<Update>>,
}

impl BenchBackend {
    fn new(layout: Vec<PaneLayout>, pane: PaneId, screen: Screen) -> Arc<Self> {
        Arc::new(Self {
            pending: Mutex::new(Some(Update {
                layout,
                screens: vec![(pane, screen)],
            })),
        })
    }

    fn push(&self, layout: Vec<PaneLayout>, pane: PaneId, screen: Screen) {
        *self.pending.lock().unwrap() = Some(Update {
            layout,
            screens: vec![(pane, screen)],
        });
    }
}

impl Backend for BenchBackend {
    fn set_visible(&self, _visible: bool) {}
    fn take_update(&self) -> Option<Update> {
        self.pending.lock().unwrap().take()
    }
    fn recycle(&self, _screens: Vec<Screen>) {}
    fn send_reserved_input(
        &self,
        _pane: PaneId,
        _input: Input,
        _reservation: Option<Arc<InputReservation>>,
    ) -> io::Result<()> {
        Ok(())
    }
    fn read_rows(&self, _pane: PaneId, _rows: Range<usize>) -> io::Result<Screen> {
        Ok(Screen::default())
    }
    fn set_size(&self, _cols: u16, _rows: u16) -> io::Result<()> {
        Ok(())
    }
    fn set_colors(&self, _foreground: Rgba, _background: Rgba) {}
    fn ignore_size(&self) -> io::Result<()> {
        Ok(())
    }
    fn failure(&self) -> Option<String> {
        None
    }
    fn is_finished(&self) -> bool {
        false
    }
    fn closed(&self) -> bool {
        false
    }
    fn take_windows_changed(&self) -> bool {
        false
    }
    fn shutdown(&self) {}
}

fn bench_appearance() -> Appearance {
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
    let mut palette = [fg; 16];
    for (i, slot) in palette.iter_mut().enumerate() {
        let f = (i as f32 + 1.0) / 16.0;
        *slot = Rgba {
            r: f,
            g: 1.0 - f * 0.5,
            b: 0.25 + f * 0.5,
            a: 1.0,
        };
    }
    Appearance {
        font_family: "Menlo".into(),
        font_size: 13.0,
        foreground: fg,
        background: bg,
        cursor: fg,
        selection: Rgba {
            r: 0.2,
            g: 0.4,
            b: 0.8,
            a: 1.0,
        },
        selection_text: fg,
        palette,
    }
}

fn styled_fill(cols: u16, rows: u16) -> Vec<u8> {
    let mut fill = Vec::new();
    for r in 0..rows {
        fill.extend_from_slice(
            format!(
                "\x1b[{};1H\x1b[1;32mRow {r:02}\x1b[0m \x1b[48;5;{}m\x1b[38;5;{}mtag\x1b[0m \x1b[4;38;5;208mdeterministic\x1b[0m ",
                r + 1,
                17 + (usize::from(r) % 30),
                200 + (usize::from(r) % 30),
            )
            .as_bytes(),
        );
        for c in 0..(cols.saturating_sub(28)) {
            fill.push(b'a' + (c % 26) as u8);
        }
    }
    fill
}

/// Every cell in a 24-bit colour of its own, which no other `step` has, as a
/// picture or a fade writes them. All are too dark to read on the ground of
/// [`bench_appearance`], so the grid has to find another for each.
fn every_colour_fill(cols: u16, rows: u16, step: usize) -> Vec<u8> {
    const LEVELS: usize = 96;
    let cells = usize::from(cols) * usize::from(rows);
    let mut fill = b"\x1b[H".to_vec();
    for cell in 0..cells {
        // A factor that shares none with the count gives each colour once.
        let colour = (step * cells + cell) * 40_507 % LEVELS.pow(3);
        let (r, rest) = (colour / LEVELS.pow(2), colour % LEVELS.pow(2));
        let letter = char::from(b'a' + (cell % 26) as u8);
        fill.extend_from_slice(
            format!("\x1b[38;2;{r};{};{}m{letter}", rest / LEVELS, rest % LEVELS).as_bytes(),
        );
    }
    fill
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let pos = (sorted.len() - 1) as f64 * p;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    if lo == hi {
        sorted[lo]
    } else {
        let frac = pos - lo as f64;
        sorted[lo] * (1.0 - frac) + sorted[hi] * frac
    }
}

fn emit(case: &str, warmups: usize, samples_ms: &[f64], extra: &str) {
    let mut sorted = samples_ms.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let med = percentile(&sorted, 0.50);
    let iqr = percentile(&sorted, 0.75) - percentile(&sorted, 0.25);
    let p95 = percentile(&sorted, 0.95);
    let min = sorted.first().copied().unwrap_or(0.0);
    let max = sorted.last().copied().unwrap_or(0.0);
    println!(
        "\nPERF_R2_JSON {{\"case\":\"{case}\",\"warmups\":{warmups},\"runs\":{},\"median_ms\":{:.3},\"iqr_ms\":{:.3},\"p95_ms\":{:.3},\"min_ms\":{:.3},\"max_ms\":{:.3},\"metrics\":{{\"elapsed_ms\":{:.3},\"elapsed_us\":{:.3},{extra}}}}}",
        sorted.len(),
        med,
        iqr,
        p95,
        min,
        max,
        med,
        med * 1000.0,
    );
}

fn precompute_screens(
    cols: u16,
    rows: u16,
    initial: &[u8],
    steps: &[Vec<u8>],
) -> (Screen, Vec<Screen>) {
    let mut term = Terminal::new(cols, rows, 1000).unwrap();
    term.write(initial);
    let mut base = Screen::default();
    term.read_screen(&mut base).unwrap();

    let mut frames = Vec::with_capacity(steps.len());
    let mut scratch = base.clone();
    for seq in steps {
        term.write(seq);
        term.read_screen(&mut scratch).unwrap();
        frames.push(scratch.clone());
    }
    (base, frames)
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_grid_paint() {
    the_sums_reach_what_they_must();
    the_ways_by_turns();
}

/// The time of a sum that is wrong says nothing.
fn the_sums_reach_what_they_must() {
    use super::readable::{DIM, TEXT, readable, trial};
    use crate::desktop::reads::contrast;
    let colour = |n: u32| {
        let [_, r, g, b] = n.wrapping_mul(0x9e_3779).to_be_bytes();
        super::rgb(r, g, b)
    };
    let dark = super::rgb(0x18, 0x19, 0x1d);
    let light = super::rgb(0xf8, 0xf7, 0xf4);
    for (name, sum) in [
        ("fine", trial::FINE),
        ("coarse", trial::COARSE),
        ("direct", trial::DIRECT),
    ] {
        for least in [TEXT, DIM] {
            let (mut moved, mut lowest, mut highest) = (0, f32::MAX, 0.0_f32);
            for n in 1..60_000 {
                let ground = [dark, light, colour(n + 7_000_000)][n as usize % 3];
                let (text, now) = (colour(n), readable(colour(n), ground, least, sum));
                if now == text {
                    assert!(contrast(text, ground) > least * 0.9999, "{name}, {n}");
                    continue;
                }
                assert!(contrast(text, ground) < least * 1.0001, "{name}, {n}");
                moved += 1;
                lowest = lowest.min(contrast(now, ground) / least);
                highest = highest.max(contrast(now, ground) / least);
            }
            println!(
                "SUM {name} {least}: {moved} moved, {lowest:.5} to {highest:.5} of what they need"
            );
            let most = if sum == trial::COARSE { 1.07 } else { 1.03 };
            assert!(lowest > 0.9999 && highest < most, "{name}, {least}");
        }
    }
}

/// The ways take turns from frame to frame, so that a drift of the machine
/// hits all of them alike. The second `off` says how fine this can see.
fn the_ways_by_turns() {
    use super::readable::trial;
    const WAYS: [(&str, u32); 5] = [
        ("off", trial::OFF),
        ("off2", trial::OFF),
        ("fine", trial::FINE),
        ("coarse", trial::COARSE),
        ("direct", trial::DIRECT),
    ];
    const WARM_UP: usize = 5;
    let (cols, rows) = (240_u16, 80_u16);
    let pane = PaneId(1);
    let layout = vec![PaneLayout {
        id: pane,
        left: 0,
        top: 0,
        cols,
        rows,
    }];
    let fill = styled_fill(cols, rows);
    let colour_steps: Vec<_> = (0..20)
        .map(|step| every_colour_fill(cols, rows, step))
        .collect();
    let full_steps: Vec<_> = (0..20)
        .map(|step| [&fill[..], format!("\x1b[1;1H{step:04}").as_bytes()].concat())
        .collect();
    let (base_screen, colour_frames) = precompute_screens(cols, rows, &fill, &colour_steps);
    let (_, full_frames) = precompute_screens(cols, rows, &fill, &full_steps);

    let mut cx = TestAppContext::single();
    crate::desktop::tests::allow_external_wakes(&mut cx);
    let backend = BenchBackend::new(layout.clone(), pane, base_screen);
    let (_wake_tx, wake_rx) = futures::channel::mpsc::unbounded();
    let backend_for_view = Arc::clone(&backend);
    let layout_for_view = layout.clone();
    let (view, vcx) = cx.add_window_view(move |_, cx| {
        TerminalView::embedded(
            backend_for_view,
            layout_for_view,
            pane,
            bench_appearance(),
            wake_rx,
            cx,
        )
    });
    vcx.refresh().unwrap();

    for (case, frames, passes) in [
        ("every_colour", &colour_frames, 60),
        ("full_redraw", &full_frames, 200),
    ] {
        let mut took: [Vec<f64>; WAYS.len()] = Default::default();
        for pass in 0..WARM_UP + passes {
            for (at, screen) in frames.iter().enumerate() {
                let way = (at + pass) % WAYS.len();
                trial::set(WAYS[way].1);
                let begin = Instant::now();
                backend.push(layout.clone(), pane, screen.clone());
                view.update(vcx, |_, cx| cx.notify());
                vcx.refresh().unwrap();
                let ms = begin.elapsed().as_secs_f64() * 1000.0;
                if pass >= WARM_UP {
                    took[way].push(ms);
                }
            }
        }
        let at = |samples: &[f64], share: f64| {
            let mut sorted = samples.to_vec();
            sorted.sort_by(f64::total_cmp);
            percentile(&sorted, share)
        };
        let off = &took[0];
        for ((name, _), took) in WAYS.iter().zip(&took) {
            let (median, p95) = (at(took, 0.5), at(took, 0.95));
            let sixths: Vec<_> = (0..6)
                .map(|sixth| {
                    let part = sixth * took.len() / 6..(sixth + 1) * took.len() / 6;
                    let less_off = at(&took[part.clone()], 0.5) - at(&off[part], 0.5);
                    format!("{less_off:+.3}")
                })
                .collect();
            println!(
                "TURNS {case} {name}: {} frames, median {median:.3}, p95 {p95:.3}; less off {:+.3}, {:+.3}; by sixths {}",
                took.len(),
                median - at(off, 0.5),
                p95 - at(off, 0.95),
                sixths.join(" "),
            );
        }
    }
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_a11y_terminal() {
    let warmups = 2;
    let runs = 10;

    for (cols, rows) in [(80u16, 24u16), (240u16, 80u16)] {
        let pane = PaneId(1);
        let layout = vec![PaneLayout {
            id: pane,
            left: 0,
            top: 0,
            cols,
            rows,
        }];
        let fill = styled_fill(cols, rows);
        let partial_steps: Vec<Vec<u8>> = (0..100usize)
            .map(|step| {
                format!(
                    "\x1b[{};{}H{}",
                    rows,
                    (step % usize::from(cols)) + 1,
                    (b'A' + (step % 26) as u8) as char
                )
                .into_bytes()
            })
            .collect();
        let cursor_steps: Vec<Vec<u8>> = (0..100usize)
            .map(|step| {
                format!(
                    "\x1b[{};{}H",
                    (step % usize::from(rows)) + 1,
                    ((step * 7) % usize::from(cols)) + 1
                )
                .into_bytes()
            })
            .collect();
        let full_steps: Vec<Vec<u8>> = (0..20usize)
            .map(|step| {
                let mut buf = Vec::with_capacity(fill.len() + 24);
                buf.extend_from_slice(&fill);
                buf.extend_from_slice(format!("\x1b[1;1H{:04}", step).as_bytes());
                buf
            })
            .collect();

        let (base_screen, partial_frames) = precompute_screens(cols, rows, &fill, &partial_steps);
        let (cursor_base, cursor_frames) = precompute_screens(cols, rows, &fill, &cursor_steps);
        let (_, full_frames) = precompute_screens(cols, rows, &fill, &full_steps);

        let mut cx = TestAppContext::single();
        crate::desktop::tests::allow_external_wakes(&mut cx);
        let backend = BenchBackend::new(layout.clone(), pane, base_screen.clone());
        let (_wake_tx, wake_rx) = futures::channel::mpsc::unbounded();
        let (view, vcx) = cx.add_window_view(move |_, cx| {
            TerminalView::embedded(
                backend,
                layout.clone(),
                pane,
                bench_appearance(),
                wake_rx,
                cx,
            )
        });
        vcx.refresh().unwrap();

        let bounds = Rect::new(0.0, 0.0, 1920.0, 1200.0);

        let run_a11y = |view: &gpui::Entity<TerminalView>,
                        vcx: &mut gpui::VisualTestContext,
                        frames: &[Screen]| {
            let mut total_nodes = 0usize;
            view.read_with(vcx, |term, _| {
                let mut grid = term.grid.borrow_mut();
                for screen in frames {
                    grid.screens.insert(pane, screen.clone());
                    accessibility::populate_terminal(
                        &mut grid,
                        pane,
                        bounds,
                        2.0,
                        true,
                        |output| match output {
                            accessibility::A11yOutput::PlainValue(value) => {
                                total_nodes += value.len();
                            }
                            accessibility::A11yOutput::Row { node, caret, .. } => {
                                black_box(&node);
                                black_box(caret);
                                total_nodes += 1;
                            }
                        },
                    );
                }
            });
            black_box(total_nodes)
        };

        // Case A: Idle rebuild (0 dirty rows, 100 frames).
        {
            let idle_frames = vec![base_screen.clone(); 100];
            let mut samples = Vec::with_capacity(runs);
            for iter in 0..(warmups + runs) {
                let t0 = Instant::now();
                run_a11y(&view, vcx, &idle_frames);
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                if iter >= warmups {
                    samples.push(ms);
                }
            }
            emit(
                &format!("perf_r2_a11y_terminal/idle_repaint_{cols}x{rows}"),
                warmups,
                &samples,
                &format!(
                    "\"cols\":{cols},\"rows\":{rows},\"frames_per_run\":{}",
                    idle_frames.len()
                ),
            );
        }

        // Case B: Single-character echo (1 dirty row per frame, 100 frames).
        {
            let mut samples = Vec::with_capacity(runs);
            for iter in 0..(warmups + runs) {
                run_a11y(&view, vcx, std::slice::from_ref(&base_screen));
                let t0 = Instant::now();
                run_a11y(&view, vcx, &partial_frames);
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                if iter >= warmups {
                    samples.push(ms);
                }
            }
            emit(
                &format!("perf_r2_a11y_terminal/partial_char_{cols}x{rows}"),
                warmups,
                &samples,
                &format!(
                    "\"cols\":{cols},\"rows\":{rows},\"frames_per_run\":{}",
                    partial_frames.len()
                ),
            );
        }

        // Case C: Cursor-only moves (0 cell changes, 100 frames).
        {
            let mut samples = Vec::with_capacity(runs);
            for iter in 0..(warmups + runs) {
                run_a11y(&view, vcx, std::slice::from_ref(&cursor_base));
                let t0 = Instant::now();
                run_a11y(&view, vcx, &cursor_frames);
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                if iter >= warmups {
                    samples.push(ms);
                }
            }
            emit(
                &format!("perf_r2_a11y_terminal/cursor_move_{cols}x{rows}"),
                warmups,
                &samples,
                &format!(
                    "\"cols\":{cols},\"rows\":{rows},\"frames_per_run\":{}",
                    cursor_frames.len()
                ),
            );
        }

        // Case D: Full-screen redraw (all rows dirty every frame, 20 frames).
        {
            let mut samples = Vec::with_capacity(runs);
            for iter in 0..(warmups + runs) {
                let t0 = Instant::now();
                run_a11y(&view, vcx, &full_frames);
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                if iter >= warmups {
                    samples.push(ms);
                }
            }
            emit(
                &format!("perf_r2_a11y_terminal/full_redraw_{cols}x{rows}"),
                warmups,
                &samples,
                &format!(
                    "\"cols\":{cols},\"rows\":{rows},\"frames_per_run\":{}",
                    full_frames.len()
                ),
            );
        }
    }
}
