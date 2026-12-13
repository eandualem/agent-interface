//! Unit tests and headless `--release` microbenchmarks for Performance Parity PR 2:
//! - Off-screen culling & inline canvas rendering for `turning_arc`, `script_symbol`, `review_symbol`
//! - Cached `status_bar()` text widths (`MeasureCache`)
//! - Device-pixel-snapped canvas `pane_cards::cli_mark` (1 layout node vs 45–100 nested divs)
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

use super::pane_cards::{cli_mark, cli_mark_spec};
use super::tests::BrowserHarness;
use crate::panes::{PaneLayout, Update};
use crate::view::{InputReservation, TerminalView, backend::Backend};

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

fn draw_frame(vcx: &mut gpui::VisualTestContext, force_refresh: bool) {
    vcx.update(|window, cx| {
        if force_refresh {
            window.refresh();
        }
        window.draw(cx).clear(cx);
    });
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
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let scale = window.scale_factor();
        let mut row = div().flex().items_center().gap(px(8.0));
        for runtime in ["claude", "antigravity", "opencode", "codex"] {
            if let Some(mark) = cli_mark(runtime, scale) {
                row = row.child(mark);
            }
        }
        row
    }
}

/// Reference of the previous nested-div `cli_mark` implementation sharing
/// [`cli_mark_spec`] so A/B benchmarks cannot drift from production logos.
fn cli_mark_div_grid_reference(runtime: &str) -> Option<gpui::Div> {
    let (rows, colour) = cli_mark_spec(runtime)?;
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
fn status_bar_measure_cache_hits_and_invalidates_on_theme_change() {
    let mut cx = TestAppContext::single();
    let snapshot = snapshot_with_agents(0, 1, 3);
    let (harness, mut vcx) = BrowserHarness::start(Some("cache"), true, snapshot, &mut cx);

    let saved_theme = super::design::tokens();
    harness
        .window
        .update(&mut vcx, |browser, window, cx| {
            browser.row_width.set(Some(px(520.0)));
            // Start from a genuinely cold cache so initial misses are deterministic.
            browser.status_measure = super::status::MeasureCache::default();
            let _ = browser.status_bar(window, cx);
            assert!(
                browser.status_measure.misses > 0,
                "cold status_bar call must populate width cache"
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

            // Switching theme tokens must invalidate the width cache.
            let alternate = super::design::builtin(!saved_theme.light);
            super::design::set_theme(alternate.clone());
            browser.status_measure.hits = 0;
            browser.status_measure.misses = 0;
            let _ = browser.status_bar(window, cx);
            assert!(
                browser.status_measure.misses > 0,
                "theme change must invalidate status_bar width cache"
            );
            super::design::set_theme(saved_theme.clone());
        })
        .unwrap();

    harness.close(&mut vcx);
}

#[test]
fn turning_arc_culls_offscreen_and_hidden_window_spinners() {
    // 1) Visible working agents at top of #agents register the view; hiding the
    //    window stops scheduling further ticks.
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
        super::components::cards::clear_arc_views();
        draw_frame(&mut vcx, true);
        assert!(
            super::components::cards::pending_arc_view_count() >= 1,
            "visible working agents should register with the arc clock"
        );

        // With WindowVisibility::Hidden, drawing must not register any view with the arc clock.
        super::components::cards::clear_arc_views();
        vcx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
        draw_frame(&mut vcx, true);
        assert_eq!(
            super::components::cards::pending_arc_view_count(),
            0,
            "hidden window must not schedule arc ticks"
        );
        vcx.simulate_visibility_change(gpui::WindowVisibility::Visible);
        draw_frame(&mut vcx, true);
        assert!(
            super::components::cards::pending_arc_view_count() >= 1,
            "restoring window visibility must resume arc clock registration"
        );

        // With reduced motion enabled, drawing must not register any view with the arc clock.
        super::components::cards::clear_arc_views();
        cx.update(|cx| cx.set_reduce_motion(true));
        draw_frame(&mut vcx, true);
        assert_eq!(
            super::components::cards::pending_arc_view_count(),
            0,
            "reduce_motion must prevent scheduling arc ticks"
        );
        cx.update(|cx| cx.set_reduce_motion(false));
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
        super::components::cards::clear_arc_views();
        draw_frame(&mut vcx, true);
        assert_eq!(
            super::components::cards::pending_arc_view_count(),
            0,
            "off-screen working agents must not schedule 22.2 Hz arc ticks"
        );
        harness.close(&mut vcx);
    }
}

#[test]
fn window_hidden_pauses_live_terminal_without_ignore_size_and_allows_layout_hide() {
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
    draw_frame(&mut vcx, true);
    assert!(backend.visible.load(Ordering::Relaxed));
    assert_eq!(backend.ignore_size_calls.load(Ordering::Relaxed), 0);
    let initial_visible_calls = backend.visible_calls.load(Ordering::Relaxed);

    // 1) Window occlusion pauses backend visibility WITHOUT calling ignore_size().
    window
        .update(&mut vcx, |live, _window, cx| {
            live.set_window_hidden(true, cx);
        })
        .unwrap();
    assert!(!backend.visible.load(Ordering::Relaxed));
    assert_eq!(
        backend.visible_calls.load(Ordering::Relaxed),
        initial_visible_calls + 1
    );
    assert_eq!(
        backend.ignore_size_calls.load(Ordering::Relaxed),
        0,
        "window_hidden must never trigger ignore_size() reflows"
    );
    assert!(
        window
            .read_with(&vcx, |live, cx| live.needs_hide(cx))
            .unwrap()
    );

    // 2) Restoring window visibility resumes backend visibility without ignore_size().
    window
        .update(&mut vcx, |live, _window, cx| {
            live.set_window_hidden(false, cx);
        })
        .unwrap();
    assert!(backend.visible.load(Ordering::Relaxed));
    assert_eq!(
        backend.visible_calls.load(Ordering::Relaxed),
        initial_visible_calls + 2
    );
    assert_eq!(backend.ignore_size_calls.load(Ordering::Relaxed), 0);

    // 3) Simultaneous hidden-window + layout-hide (e.g. tab switch while window is
    //    occluded) must still report needs_hide() and release ignore_size() on hide().
    window
        .update(&mut vcx, |live, _window, cx| {
            live.set_window_hidden(true, cx);
        })
        .unwrap();
    assert!(!backend.visible.load(Ordering::Relaxed));
    assert_eq!(backend.ignore_size_calls.load(Ordering::Relaxed), 0);
    assert!(
        window
            .read_with(&vcx, |live, cx| live.needs_hide(cx))
            .unwrap()
    );
    window
        .update(&mut vcx, |live, _window, cx| {
            live.hide(cx);
            assert!(
                !live.needs_hide(cx),
                "needs_hide must clear immediately after layout hide releases ignore_size"
            );
        })
        .unwrap();
    assert_eq!(
        backend.ignore_size_calls.load(Ordering::Relaxed),
        1,
        "layout hide while window_hidden must still call ignore_size()"
    );
    assert!(!window.read_with(&vcx, |live, _| live.is_shown()).unwrap());

    // 4) Restoring window visibility while layout-hidden keeps the terminal hidden.
    window
        .update(&mut vcx, |live, _window, cx| {
            live.set_window_hidden(false, cx);
        })
        .unwrap();
    assert!(!backend.visible.load(Ordering::Relaxed));

    window
        .update(&mut vcx, |_, window, _| window.remove_window())
        .unwrap();
    vcx.run_until_parked();
}

#[test]
fn cli_mark_canvas_matches_div_grid_layout_bounds() {
    let mut cx = TestAppContext::single();
    let canvas_bounds = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let div_bounds = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));

    struct BoundsProbe {
        use_canvas: bool,
        out: std::rc::Rc<std::cell::RefCell<Vec<gpui::Size<gpui::Pixels>>>>,
    }
    impl Render for BoundsProbe {
        fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let scale = window.scale_factor();
            self.out.borrow_mut().clear();
            let mut row = div().flex().items_center().gap(px(4.0));
            for runtime in ["claude", "antigravity", "opencode", "codex"] {
                let mark = if self.use_canvas {
                    cli_mark(runtime, scale).unwrap().into_any_element()
                } else {
                    cli_mark_div_grid_reference(runtime)
                        .unwrap()
                        .into_any_element()
                };
                let out = self.out.clone();
                row = row.child(
                    div().relative().child(mark).child(
                        gpui::canvas(
                            move |bounds, _, _| out.borrow_mut().push(bounds.size),
                            |_, _, _, _| (),
                        )
                        .absolute()
                        .inset_0(),
                    ),
                );
            }
            row
        }
    }

    let w1 = cx.add_window(|_, _| BoundsProbe {
        use_canvas: true,
        out: canvas_bounds.clone(),
    });
    let mut vcx1 = gpui::VisualTestContext::from_window(w1.into(), &cx);
    draw_frame(&mut vcx1, true);
    let w2 = cx.add_window(|_, _| BoundsProbe {
        use_canvas: false,
        out: div_bounds.clone(),
    });
    let mut vcx2 = gpui::VisualTestContext::from_window(w2.into(), &cx);
    draw_frame(&mut vcx2, true);

    assert_eq!(canvas_bounds.borrow().len(), 4);
    assert_eq!(
        *canvas_bounds.borrow(),
        *div_bounds.borrow(),
        "canvas cli_mark layout bounds must match previous div-grid bounds"
    );

    w1.update(&mut vcx1, |_, w, _| w.remove_window()).unwrap();
    w2.update(&mut vcx2, |_, w, _| w.remove_window()).unwrap();
    vcx1.run_until_parked();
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
            draw_frame(&mut vcx, true);
        }
        let mut samples = Vec::with_capacity(200);
        for _ in 0..200 {
            let t0 = Instant::now();
            draw_frame(&mut vcx, true);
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
            draw_frame(&mut vcx, true);
        }
        let mut samples = Vec::with_capacity(200);
        for _ in 0..200 {
            let t0 = Instant::now();
            draw_frame(&mut vcx, true);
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
        super::components::cards::clear_arc_views();
        for _ in 0..3 {
            draw_frame(&mut vcx, true);
        }
        let mut samples = Vec::with_capacity(60);
        let mut notified_total = 0usize;
        for _ in 0..60 {
            let t0 = Instant::now();
            let n = super::components::cards::bench_step_arc_clock(&mut vcx);
            notified_total += n;
            vcx.run_until_parked();
            samples.push(t0.elapsed().as_nanos() as u64);
        }
        eprintln!("[perf_pr2] arc_tick/{label}: notified_views_over_60_ticks={notified_total}");
        report(&format!("arc_tick/{label}"), &mut samples);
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
        draw_frame(&mut vcx, true);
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
