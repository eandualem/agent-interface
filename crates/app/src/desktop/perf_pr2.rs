//! Unit tests and headless `--release` microbenchmarks for Performance Parity PR 2:
//! - Decoupled 22.2 Hz `turning_arc` (`ArcLayer` + cached `BrowserBody`) and off-screen culling
//! - Cached `status_bar()` text widths (`MeasureCache`)
//! - Canvas-based `pane_cards::cli_mark` (1 layout node vs 45–100 nested divs)
//! - `window_hidden` propagation to `LiveTerminal` without `ignore-size` reflows +
//!   guarded `LiveTerminal::render` appearance/quiet_end diffs
//!
//! Run microbenchmarks on a quiet host with:
//! `cargo test --release -p agent-interface-app --lib -- --ignored --nocapture --test-threads=1 desktop::perf_pr2`

use std::hint::black_box;
use std::io;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use agent_interface_roster::Snapshot;
use agent_interface_term::{Screen, Terminal, input::Input};
use agent_interface_tmux::control::PaneId;
use gpui::{Context, IntoElement, Render, Rgba, TestAppContext, Window, div, prelude::*, px};

use super::pane_cards::cli_mark;
use super::tests::BrowserHarness;
use crate::panes::{PaneLayout, Update};
use crate::view::{Backend, InputReservation, TerminalView};

fn report(name: &str, samples_ns: &mut [u64]) {
    samples_ns.sort_unstable();
    let n = samples_ns.len();
    let p50 = samples_ns[n / 2] as f64 / 1_000.0;
    let p95 = samples_ns[(n * 95) / 100] as f64 / 1_000.0;
    let min = samples_ns[0] as f64 / 1_000.0;
    let max = samples_ns[n - 1] as f64 / 1_000.0;
    let total_ms = samples_ns.iter().sum::<u64>() as f64 / 1_000_000.0;
    eprintln!(
        "[perf_pr2] {name}: n={n} total={total_ms:.2}ms min={min:.1}us p50={p50:.1}us p95={p95:.1}us max={max:.1}us"
    );
}

fn snapshot_with_agents(needs_you: usize, working: usize, idle: usize) -> Snapshot {
    let mut snapshot = Snapshot::default();
    let mut idx = 0usize;
    for _ in 0..needs_you {
        snapshot
            .states
            .insert(format!("agent-{idx:02}"), "waiting_for_human".to_owned());
        idx += 1;
    }
    for _ in 0..working {
        snapshot
            .states
            .insert(format!("agent-{idx:02}"), "busy".to_owned());
        idx += 1;
    }
    for _ in 0..idle {
        snapshot
            .states
            .insert(format!("agent-{idx:02}"), "idle".to_owned());
        idx += 1;
    }
    snapshot.observed_at = Some(Instant::now());
    snapshot
}

struct CliMarksCanvasView;

impl Render for CliMarksCanvasView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let mut row = div().flex().items_center().gap(px(8.0));
        for runtime in ["claude", "antigravity", "opencode", "codex"] {
            if let Some(mark) = cli_mark(runtime) {
                row = row.child(mark);
            }
        }
        row
    }
}

/// Reference of the previous nested-div `cli_mark` implementation for A/B benchmarking.
fn cli_mark_div_grid_reference(runtime: &str) -> Option<gpui::Div> {
    type CellColour = fn(char) -> Option<u32>;
    let (rows, colour): (&[&str], CellColour) = match runtime {
        "claude" => (
            &[
                " ####### ",
                " # ### # ",
                "#########",
                " ####### ",
                " # # # # ",
            ],
            |_| Some(0xd97757),
        ),
        "antigravity" => (
            &[
                "    or    ",
                "   yorr   ",
                "  ggyrrm  ",
                "  gg  pm  ",
                " tg    pp ",
                " tt    bp ",
                "tt      bb",
                "bb      bb",
            ],
            |cell| match cell {
                'o' => Some(0xf09a3e),
                'r' => Some(0xe8665a),
                'y' => Some(0xc9a24a),
                'g' => Some(0x86b45a),
                'm' => Some(0xc46c9c),
                'p' => Some(0x8e6fe0),
                't' => Some(0x4fb59b),
                _ => Some(0x5b8def),
            },
        ),
        "opencode" => (
            &[
                "########", "########", "##    ##", "##    ##", "##    ##", "##    ##", "##    ##",
                "##    ##", "########", "########",
            ],
            |_| None,
        ),
        "codex" => (
            &[
                "#         ",
                " #        ",
                "  #       ",
                " #        ",
                "#   ######",
            ],
            |_| None,
        ),
        _ => return None,
    };
    let cell = px(super::design::tokens().size.icon / 10.0);
    Some(div().flex().flex_col().children(rows.iter().map(|row| {
        div().flex().children(row.chars().map(|ch| {
            let pixel = div().size(cell);
            if ch == ' ' {
                pixel
            } else {
                pixel.bg(colour(ch).map_or(super::design::colors().text, gpui::rgb))
            }
        }))
    })))
}

struct CliMarksDivGridView;

impl Render for CliMarksDivGridView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let mut row = div().flex().items_center().gap(px(8.0));
        for runtime in ["claude", "antigravity", "opencode", "codex"] {
            if let Some(mark) = cli_mark_div_grid_reference(runtime) {
                row = row.child(mark);
            }
        }
        row
    }
}

struct MockTerminalBackend {
    pending: Mutex<Option<Update>>,
    visible: AtomicBool,
    visible_calls: AtomicUsize,
    ignore_size_calls: AtomicUsize,
}

impl MockTerminalBackend {
    fn new(layout: Vec<PaneLayout>, pane: PaneId, screen: Screen) -> Arc<Self> {
        Arc::new(Self {
            pending: Mutex::new(Some(Update {
                layout,
                screens: vec![(pane, screen)],
            })),
            visible: AtomicBool::new(true),
            visible_calls: AtomicUsize::new(0),
            ignore_size_calls: AtomicUsize::new(0),
        })
    }
}

impl Backend for MockTerminalBackend {
    fn set_visible(&self, visible: bool) {
        self.visible.store(visible, Ordering::Relaxed);
        self.visible_calls.fetch_add(1, Ordering::Relaxed);
    }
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
        self.ignore_size_calls.fetch_add(1, Ordering::Relaxed);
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

fn make_terminal_fixture() -> (Arc<MockTerminalBackend>, Vec<PaneLayout>, PaneId) {
    let mut term = Terminal::new(80, 24, 0).unwrap();
    term.write(b"hello from live terminal benchmark\r\n");
    let mut screen = Screen::default();
    term.read_screen(&mut screen).unwrap();
    let pane = PaneId(1);
    let layout = vec![PaneLayout {
        id: pane,
        left: 0,
        top: 0,
        cols: 80,
        rows: 24,
    }];
    let backend = MockTerminalBackend::new(layout.clone(), pane, screen);
    (backend, layout, pane)
}

#[test]
fn status_bar_measure_cache_hits_on_steady_renders() {
    let mut cx = TestAppContext::single();
    let snapshot = snapshot_with_agents(0, 1, 3);
    let (harness, mut vcx) = BrowserHarness::start(Some("cache"), true, snapshot, &mut cx);

    harness
        .window
        .update(&mut vcx, |browser, window, cx| {
            browser.row_width.set(Some(px(520.0)));
            browser.status_measure.hits = 0;
            browser.status_measure.misses = 0;
            let _ = browser.status_bar(window, cx);
            assert!(
                browser.status_measure.misses > 0,
                "first narrow status_bar call must populate width cache"
            );
            browser.status_measure.hits = 0;
            browser.status_measure.misses = 0;
            let _ = browser.status_bar(window, cx);
            assert_eq!(
                browser.status_measure.misses, 0,
                "second identical status_bar call must have zero shaping misses"
            );
            assert!(
                browser.status_measure.hits > 0,
                "second identical status_bar call must hit cached widths"
            );
        })
        .unwrap();

    harness.close(&mut vcx);
}

#[test]
fn turning_arc_decouples_browser_body_and_culls_offscreen_spinners() {
    // 1) Visible working agents at top of #agents: ArcLayer ticks without re-running BrowserBody.
    {
        let mut cx = TestAppContext::single();
        let snapshot = snapshot_with_agents(0, 3, 22);
        let (harness, mut vcx) = BrowserHarness::start(Some("arc-vis"), true, snapshot, &mut cx);
        harness
            .window
            .update(&mut vcx, |browser, _window, cx| {
                if let Some(layout) = &mut browser.layout {
                    layout.model_mut().show_agents = true;
                }
                cx.notify();
            })
            .unwrap();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            super::components::cards::pending_arc_view_count() >= 1,
            "visible working agents should register ArcLayer with the arc clock"
        );
        let body_renders = harness
            .window
            .read_with(&vcx, |b, _| b.body_renders.clone())
            .unwrap();
        let before = body_renders.load(Ordering::Relaxed);
        for _ in 0..5 {
            let notified = super::components::cards::bench_step_arc_clock(&mut vcx);
            assert!(notified >= 1, "arc clock should wake ArcLayer");
            let _ = vcx.update(|window, cx| window.draw(cx));
        }
        let after = body_renders.load(Ordering::Relaxed);
        assert_eq!(
            after, before,
            "22.2 Hz arc ticks must not re-run Browser::render_body() (before={before}, after={after})"
        );
        harness.close(&mut vcx);
    }

    // 2) Working agents pushed below the 9-row #agents viewport by 15 higher-priority
    //    needs-you rows: zero pending arc views.
    {
        let mut cx = TestAppContext::single();
        let snapshot = snapshot_with_agents(15, 3, 7);
        let (harness, mut vcx) = BrowserHarness::start(Some("arc-off"), true, snapshot, &mut cx);
        harness
            .window
            .update(&mut vcx, |browser, _window, cx| {
                if let Some(layout) = &mut browser.layout {
                    layout.model_mut().show_agents = true;
                }
                cx.notify();
            })
            .unwrap();
        // Drain any leftover entries from prior tests, then draw once.
        let _ = super::components::cards::bench_step_arc_clock(&mut vcx);
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            super::components::cards::pending_arc_view_count(),
            0,
            "off-screen working agents must not schedule 22.2 Hz arc ticks"
        );
        harness.close(&mut vcx);
    }
}

#[test]
fn window_hidden_pauses_live_terminal_without_ignore_size_reflow() {
    let mut cx = TestAppContext::single();
    let (backend, layout, pane) = make_terminal_fixture();
    let (_tx, rx) = futures::channel::mpsc::unbounded();
    let window = cx.add_window(|_window, cx| {
        let view = cx.new(|cx| {
            TerminalView::embedded(
                backend.clone(),
                layout,
                pane,
                super::terminal::appearance(),
                rx,
                cx,
            )
        });
        super::terminal::LiveTerminal::bench_attached(view)
    });
    let mut vcx = gpui::VisualTestContext::from_window(window.into(), &cx);
    // Initial draw establishes terminal size contribution (`contributes_size = true`).
    vcx.update(|window, cx| {
        window.refresh();
        let _ = window.draw(cx);
    });
    assert!(backend.visible.load(Ordering::Relaxed));
    assert_eq!(backend.ignore_size_calls.load(Ordering::Relaxed), 0);

    // Window occlusion pauses backend visibility WITHOUT calling ignore_size().
    window
        .update(&mut vcx, |live, _window, cx| {
            live.set_window_hidden(true, cx);
        })
        .unwrap();
    assert!(!backend.visible.load(Ordering::Relaxed));
    assert_eq!(
        backend.ignore_size_calls.load(Ordering::Relaxed),
        0,
        "window_hidden must never trigger ignore_size() reflows"
    );
    // Layout hide must still recognize that size contribution hasn't been released.
    let still_needs_hide = window
        .read_with(&vcx, |live, cx| live.needs_hide(cx))
        .unwrap();
    assert!(still_needs_hide);

    // Restoring window visibility resumes backend visibility without ignore_size().
    window
        .update(&mut vcx, |live, _window, cx| {
            live.set_window_hidden(false, cx);
        })
        .unwrap();
    assert!(backend.visible.load(Ordering::Relaxed));
    assert_eq!(backend.ignore_size_calls.load(Ordering::Relaxed), 0);

    // Explicit layout hide (e.g. tab switch) DOES release size contribution via ignore_size().
    window
        .update(&mut vcx, |live, _window, cx| {
            live.hide(cx);
        })
        .unwrap();
    assert!(!backend.visible.load(Ordering::Relaxed));
    assert_eq!(backend.ignore_size_calls.load(Ordering::Relaxed), 1);

    window
        .update(&mut vcx, |_, window, _| window.remove_window())
        .unwrap();
    vcx.run_until_parked();
}

#[test]
#[ignore = "microbenchmark; run explicitly with --release -- --ignored --nocapture --test-threads=1"]
fn perf_pr2_status_bar() {
    let mut cx = TestAppContext::single();
    let snapshot = snapshot_with_agents(0, 2, 4);
    let (harness, mut vcx) = BrowserHarness::start(Some("bench"), true, snapshot, &mut cx);

    for (label, width) in [("wide_1280", 1280.0_f32), ("narrow_520", 520.0_f32)] {
        harness
            .window
            .update(&mut vcx, |browser, _window, _cx| {
                browser.row_width.set(Some(px(width)));
            })
            .unwrap();
        for _ in 0..5 {
            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    black_box(browser.status_bar(window, cx));
                })
                .unwrap();
        }
        let mut samples = Vec::with_capacity(200);
        for _ in 0..200 {
            let t0 = Instant::now();
            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    black_box(browser.status_bar(window, cx));
                })
                .unwrap();
            samples.push(t0.elapsed().as_nanos() as u64);
        }
        report(&format!("status_bar/{label}"), &mut samples);
    }

    harness.close(&mut vcx);
}

#[test]
#[ignore = "microbenchmark; run explicitly with --release -- --ignored --nocapture --test-threads=1"]
fn perf_pr2_cli_mark() {
    // Baseline reference: old 45-100 nested div grid per logo.
    {
        let mut cx = TestAppContext::single();
        let window = cx.add_window(|_, _| CliMarksDivGridView);
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), &cx);
        for _ in 0..5 {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        }
        let mut samples = Vec::with_capacity(200);
        for _ in 0..200 {
            let t0 = Instant::now();
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
            samples.push(t0.elapsed().as_nanos() as u64);
        }
        report("cli_mark/div_grid_before_4_logos", &mut samples);
        window
            .update(&mut vcx, |_, window, _| window.remove_window())
            .unwrap();
        vcx.run_until_parked();
    }

    // New canvas implementation: 1 canvas node per logo with coalesced horizontal quads.
    {
        let mut cx = TestAppContext::single();
        let window = cx.add_window(|_, _| CliMarksCanvasView);
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), &cx);
        for _ in 0..5 {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        }
        let mut samples = Vec::with_capacity(200);
        for _ in 0..200 {
            let t0 = Instant::now();
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
            samples.push(t0.elapsed().as_nanos() as u64);
        }
        report("cli_mark/canvas_after_4_logos", &mut samples);
        window
            .update(&mut vcx, |_, window, _| window.remove_window())
            .unwrap();
        vcx.run_until_parked();
    }
}

#[test]
#[ignore = "microbenchmark; run explicitly with --release -- --ignored --nocapture --test-threads=1"]
fn perf_pr2_arc_tick() {
    for (label, needs_you, working, idle) in [
        ("25_agents_3_working_visible", 0usize, 3usize, 22usize),
        ("25_agents_3_working_offscreen", 15usize, 3usize, 7usize),
    ] {
        let mut cx = TestAppContext::single();
        let snapshot = snapshot_with_agents(needs_you, working, idle);
        let (harness, mut vcx) = BrowserHarness::start(Some("bench"), true, snapshot, &mut cx);
        harness
            .window
            .update(&mut vcx, |browser, _window, cx| {
                if let Some(layout) = &mut browser.layout {
                    layout.model_mut().show_agents = true;
                }
                cx.notify();
            })
            .unwrap();
        // Drain any stale entries from prior iterations before measuring.
        let _ = super::components::cards::bench_step_arc_clock(&mut vcx);
        for _ in 0..3 {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        }
        // Full Browser::render_body reference cost (equivalent to old coupled tick).
        let mut coupled_samples = Vec::with_capacity(30);
        for _ in 0..30 {
            let t0 = Instant::now();
            harness
                .window
                .update(&mut vcx, |_browser, _window, cx| cx.notify())
                .unwrap();
            let _ = vcx.update(|window, cx| window.draw(cx));
            coupled_samples.push(t0.elapsed().as_nanos() as u64);
        }
        report(
            &format!("arc_tick/{label}/coupled_full_browser"),
            &mut coupled_samples,
        );

        // Decoupled ArcLayer tick cost.
        let body_renders = harness
            .window
            .read_with(&vcx, |b, _| b.body_renders.clone())
            .unwrap();
        let before = body_renders.load(Ordering::Relaxed);
        let mut samples = Vec::with_capacity(60);
        let mut notified_total = 0usize;
        for _ in 0..60 {
            let t0 = Instant::now();
            let n = super::components::cards::bench_step_arc_clock(&mut vcx);
            notified_total += n;
            if n > 0 {
                let _ = vcx.update(|window, cx| window.draw(cx));
            }
            samples.push(t0.elapsed().as_nanos() as u64);
        }
        let body_delta = body_renders.load(Ordering::Relaxed) - before;
        eprintln!(
            "[perf_pr2] arc_tick/{label}: notified_views={notified_total} body_renders={body_delta}"
        );
        report(&format!("arc_tick/{label}/decoupled"), &mut samples);
        harness.close(&mut vcx);
    }
}

#[test]
#[ignore = "microbenchmark; run explicitly with --release -- --ignored --nocapture --test-threads=1"]
fn perf_pr2_live_terminal_render() {
    let mut cx = TestAppContext::single();
    let (backend, layout, pane) = make_terminal_fixture();
    let (_tx, rx) = futures::channel::mpsc::unbounded();
    let window = cx.add_window(|_window, cx| {
        let view = cx.new(|cx| {
            TerminalView::embedded(
                backend.clone(),
                layout,
                pane,
                super::terminal::appearance(),
                rx,
                cx,
            )
        });
        super::terminal::LiveTerminal::bench_attached(view)
    });
    let mut vcx = gpui::VisualTestContext::from_window(window.into(), &cx);
    for _ in 0..5 {
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
    }
    let mut samples = Vec::with_capacity(200);
    for _ in 0..200 {
        let t0 = Instant::now();
        window
            .update(&mut vcx, |live, window, cx| {
                black_box(live.render(window, cx));
            })
            .unwrap();
        samples.push(t0.elapsed().as_nanos() as u64);
    }
    report("live_terminal_render/steady_state", &mut samples);
    window
        .update(&mut vcx, |_, window, _| window.remove_window())
        .unwrap();
    vcx.run_until_parked();
}
