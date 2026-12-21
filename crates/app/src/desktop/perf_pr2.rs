//! Unit tests for Performance Parity PR 2:
//! - Off-screen culling & inline canvas rendering for `script_symbol`, `review_symbol`
//! - Cached `status_bar()` text widths (`MeasureCache`)
//! - Device-pixel-snapped canvas `pane_cards::cli_mark` (1 layout node vs 45–100 nested divs)
//! - `window_hidden` propagation to `LiveTerminal` without `ignore-size` reflows +
//!   guarded `LiveTerminal::render` appearance/quiet_end diffs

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

/// Reference of the previous nested-div `cli_mark` implementation sharing
/// [`cli_mark_spec`] so layout bounds parity cannot drift from production logos.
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
fn working_agents_ask_for_no_redraw() {
    let mut cx = TestAppContext::single();
    let snapshot = snapshot_with_agents(0, 3, 22);
    let (harness, mut vcx) = BrowserHarness::start(Some("arc"), true, snapshot, &mut cx);
    harness
        .window
        .update(&mut vcx, |browser, _window, cx| {
            if let Some(layout) = &mut browser.layout {
                layout.model_mut().show_agents = true;
            }
            cx.notify();
        })
        .unwrap();
    super::components::cards::clear_mark_views();
    draw_frame(&mut vcx, true);
    assert_eq!(super::components::cards::pending_mark_view_count(), 0);
    harness.close(&mut vcx);
}

/// A running review's mark, `top` pixels down a clipped 40-pixel box.
struct ReviewMark {
    top: f32,
}

impl Render for ReviewMark {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size(px(40.0))
            .overflow_hidden()
            .child(div().h(px(self.top)).flex_shrink_0())
            .child(super::components::review_symbol(true))
    }
}

#[test]
fn review_mark_redraws_only_while_it_can_be_seen() {
    use super::components::cards::{clear_mark_views, pending_mark_view_count};
    let mut cx = TestAppContext::single();
    let window = cx.add_window(|_, _| ReviewMark { top: 0.0 });
    let mut vcx = gpui::VisualTestContext::from_window(window.into(), &cx);
    let pending = |vcx: &mut gpui::VisualTestContext| {
        clear_mark_views();
        draw_frame(vcx, true);
        pending_mark_view_count()
    };
    assert_eq!(pending(&mut vcx), 1);

    vcx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
    assert_eq!(pending(&mut vcx), 0, "hidden window");
    vcx.simulate_visibility_change(gpui::WindowVisibility::Visible);
    assert_eq!(pending(&mut vcx), 1, "shown again");

    cx.update(|cx| cx.set_reduce_motion(true));
    assert_eq!(pending(&mut vcx), 0, "reduced motion");
    cx.update(|cx| cx.set_reduce_motion(false));

    window
        .update(&mut vcx, |mark, _, _| mark.top = 60.0)
        .unwrap();
    assert_eq!(pending(&mut vcx), 0, "scrolled out of sight");
    window
        .update(&mut vcx, |_, window, _| window.remove_window())
        .unwrap();
    vcx.run_until_parked();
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

fn median_ms(samples: &[f64]) -> f64 {
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    (percentile(&sorted, 0.50) * 1000.0).round() / 1000.0
}

fn emit_perf(case: &str, warmups: usize, samples_ms: &[f64], mut extra: serde_json::Value) {
    let mut sorted = samples_ms.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let median = percentile(&sorted, 0.50);
    let p25 = percentile(&sorted, 0.25);
    let p75 = percentile(&sorted, 0.75);
    let p95 = percentile(&sorted, 0.95);
    let min = sorted.first().copied().unwrap_or(0.0);
    let max = sorted.last().copied().unwrap_or(0.0);
    if let Some(map) = extra.as_object_mut() {
        map.entry("elapsed_ms")
            .or_insert_with(|| serde_json::json!((median * 1000.0).round() / 1000.0));
        map.entry("elapsed_us")
            .or_insert_with(|| serde_json::json!((median * 1_000_000.0).round() / 1000.0));
    }
    println!(
        "\nPERF_R2_JSON {}",
        serde_json::json!({
            "case": case,
            "warmups": warmups,
            "runs": sorted.len(),
            "median_ms": (median * 1000.0).round() / 1000.0,
            "iqr_ms": ((p75 - p25) * 1000.0).round() / 1000.0,
            "p95_ms": (p95 * 1000.0).round() / 1000.0,
            "min_ms": (min * 1000.0).round() / 1000.0,
            "max_ms": (max * 1000.0).round() / 1000.0,
            "metrics": extra,
        })
    );
}

fn fleet_snapshot(n: usize) -> Snapshot {
    let mut snapshot = Snapshot::default();
    for i in 0..n {
        let name = format!("agent-{i:04}");
        let state = match i % 10 {
            0 => "waiting_for_human",
            1 | 2 => "busy",
            _ => "idle",
        };
        let runtime = if i.is_multiple_of(2) { "codex" } else { "claude" };
        snapshot.states.insert(name.clone(), state.to_owned());
        snapshot.details.insert(
            name,
            agent_interface_roster::AgentDetails {
                registration_id: Some(format!("{:032x}", i + 1)),
                online: Some(true),
                runtime: Some(runtime.into()),
                dir: Some(format!("/work/repo-{:02}", i % 5)),
                state_since: Some(1_700_000_000.0),
                ..agent_interface_roster::AgentDetails::default()
            },
        );
    }
    snapshot.observed_at = Some(Instant::now());
    snapshot
}

fn responses_page_with_chains(n: usize) -> agent_interface_roster::views::ReportPage {
    use agent_interface_roster::views::{ReportContent, ReportItem, ReportPage};
    let items: Vec<ReportItem> = (1..=n as u64)
        .rev()
        .map(|id| ReportItem {
            id,
            author: format!("agent-{:02}", id % 10),
            author_id: Some(format!("{id:032x}")),
            registered: true,
            created_at: "2026-12-04T09:00:00Z".into(),
            conversation_id: Some(id.to_string()),
            content: ReportContent::Response {
                question: format!("Question {id}?"),
                answer: "Answer text.".into(),
                action: String::new(),
                superseded_by: None,
                blocks: Vec::new(),
                part_of: None,
                began: Some("2026-12-04T09:00:00Z".into()),
            },
        })
        .collect();
    ReportPage {
        items,
        next: None,
        agents: Vec::new(),
        runtimes: std::collections::BTreeMap::new(),
    }
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_fleet_sidebar_and_status() {
    use std::hint::black_box;
    use std::time::Duration;

    // 1) Sidebar agent tree draw (show_agents true vs false) + LiveAgents::update (1 change).
    for n in [25usize, 250, 1000] {
        for show_agents in [true, false] {
            let mut cx = TestAppContext::single();
            let (harness, mut vcx) =
                BrowserHarness::start(Some("sidebar"), true, fleet_snapshot(n), &mut cx);
            harness
                .window
                .update(&mut vcx, |browser, _, cx| {
                    if let Some(layout) = &mut browser.layout {
                        layout.model_mut().show_agents = show_agents;
                    }
                    cx.notify();
                })
                .unwrap();
            let warmups = 5;
            let frames = 60;
            let mut samples = Vec::with_capacity(frames);
            for iter in 0..(warmups + frames) {
                let t0 = Instant::now();
                draw_frame(&mut vcx, true);
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                if iter >= warmups {
                    samples.push(ms);
                }
            }
            let total_ms: f64 = samples.iter().sum();
            emit_perf(
                &format!("perf_r2_fleet_sidebar_and_status/sidebar_draw_{n}_shown_{show_agents}"),
                warmups,
                &samples,
                serde_json::json!({
                    "agents": n,
                    "show_agents": show_agents,
                    "frames": frames,
                    "total_ms": (total_ms * 1000.0).round() / 1000.0,
                }),
            );
            harness.close(&mut vcx);
        }

        let mut snap_busy = fleet_snapshot(n);
        snap_busy.states.insert("agent-0000".into(), "busy".into());
        let mut snap_idle = snap_busy.clone();
        snap_idle.states.insert("agent-0000".into(), "idle".into());
        let agents = super::agent_status::LiveAgents::for_identity(
            agent_interface_roster::profiles::Identity {
                profile_id: "perf-profile".into(),
                installation_id: "perf-install".into(),
                lifecycle_id: "perf-life".into(),
            },
            snap_idle.clone(),
        );
        let warmups = 5;
        let runs = 60;
        let mut samples = Vec::with_capacity(runs);
        for iter in 0..(warmups + runs) {
            let next = if iter.is_multiple_of(2) { &snap_busy } else { &snap_idle }.clone();
            let t0 = Instant::now();
            let changed = agents.update(next);
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            assert!(changed);
            if iter >= warmups {
                samples.push(ms);
            }
        }
        emit_perf(
            &format!("perf_r2_fleet_sidebar_and_status/live_agents_update_1_change_{n}"),
            warmups,
            &samples,
            serde_json::json!({ "agents": n }),
        );
    }

    // 2) Status bar quick_count(Responses): 0, 50, 500 chains at row_width 520 vs 1600.
    for chains in [0usize, 50, 500] {
        let mut cx = TestAppContext::single();
        let (harness, mut vcx) =
            BrowserHarness::start(Some("status"), true, snapshot_with_agents(0, 1, 3), &mut cx);
        let page = responses_page_with_chains(chains);
        harness
            .window
            .update(&mut vcx, |browser, window, cx| {
                browser.set_quick_responses_page(page);
                assert_eq!(browser.quick_count(super::quick::Quick::Responses, cx), chains);
                for width in [520.0f32, 1600.0] {
                    browser.row_width.set(Some(px(width)));
                    let warmups = 5;
                    let renders = 100;
                    let mut samples = Vec::with_capacity(renders);
                    for iter in 0..(warmups + renders) {
                        let t0 = Instant::now();
                        black_box(browser.status_bar(window, cx));
                        let ms = t0.elapsed().as_secs_f64() * 1000.0;
                        if iter >= warmups {
                            samples.push(ms);
                        }
                    }
                    let total_ms: f64 = samples.iter().sum();
                    let case = format!(
                        "perf_r2_fleet_sidebar_and_status/status_bar_responses_{chains}_width_{}",
                        width as u32
                    );
                    emit_perf(
                        &case,
                        warmups,
                        &samples,
                        serde_json::json!({
                            "chains": chains,
                            "row_width": width as u32,
                            "renders": renders,
                            "total_ms": (total_ms * 1000.0).round() / 1000.0,
                        }),
                    );
                }
            })
            .unwrap();
        harness.close(&mut vcx);
    }

    // 3) close_finished_swarm_tabs: N=10, 100, 500 swarms of 4 members, 100 unchanged calls.
    for n in [10usize, 100, 500] {
        let swarms: Vec<agent_interface_roster::Swarm> = (0..n)
            .map(|i| agent_interface_roster::Swarm {
                name: format!("sw-{i:04}"),
                initiator: format!("init-{i:04}"),
                members: (0..4).map(|m| format!("m-{i:04}-{m}")).collect(),
                integration: None,
            })
            .collect();
        let snap = Snapshot {
            swarms_read: true,
            swarms,
            observed_at: Some(Instant::now()),
            ..Snapshot::default()
        };
        let mut cx = TestAppContext::single();
        let (harness, mut vcx) = BrowserHarness::start(Some("swarms"), true, snap, &mut cx);
        let warmups = 3;
        let runs = 10;
        let calls_per_run = 100;
        let mut samples = Vec::with_capacity(runs);
        harness
            .window
            .update(&mut vcx, |browser, _, cx| {
                // Prewarm watched_swarms once.
                assert!(!browser.close_finished_swarm_tabs(cx));
                for iter in 0..(warmups + runs) {
                    let t0 = Instant::now();
                    for _ in 0..calls_per_run {
                        assert!(!browser.close_finished_swarm_tabs(cx));
                    }
                    let ms = t0.elapsed().as_secs_f64() * 1000.0;
                    if iter >= warmups {
                        samples.push(ms);
                    }
                }
            })
            .unwrap();
        emit_perf(
            &format!("perf_r2_fleet_sidebar_and_status/close_finished_swarm_tabs_{n}_swarms"),
            warmups,
            &samples,
            serde_json::json!({
                "swarms": n,
                "members_per_swarm": 4,
                "calls_per_run": calls_per_run,
            }),
        );
        harness.close(&mut vcx);
    }

    // 4) Multi-window start_bound redraw storm: two open_bound_browser windows on separate
    //    FakeCores in one TestAppContext, each with clean MockTerminalBackend panes mounted,
    //    pushing 20 alternating busy/idle incremental SSE updates + 20 unchanged resync polls
    //    to window A without forcing draws.
    {
        use super::scenarios::{close_browser, open_bound_browser, route_default_core};
        use gpui::VisualTestContext;

        type CleanPane = (
            gpui::Entity<TerminalView>,
            futures::channel::mpsc::UnboundedSender<()>,
        );

        const CLEAN_PANES: usize = 4;

        fn mount_clean_terminals(
            window: gpui::WindowHandle<super::Browser>,
            vcx: &mut VisualTestContext,
            panes: usize,
        ) -> Vec<CleanPane> {
            window
                .update(vcx, |browser, _, cx| {
                    let connection = {
                        let space = browser
                            .layout
                            .as_ref()
                            .unwrap()
                            .model()
                            .workspace()
                            .unwrap();
                        match browser.workspace_profiles.route(space) {
                            super::workspace_profiles::Route::Bound(connection) => {
                                connection.clone()
                            }
                            _ => panic!("expected bound workspace"),
                        }
                    };
                    let leaves = {
                        let model = browser.layout.as_mut().unwrap().model_mut();
                        model.add_tab(Some("Clean".into()), "/work".into(), false);
                        for _ in 1..panes {
                            assert!(model.split(
                                agent_interface_model::Direction::Right,
                                "/work".into(),
                                false,
                            ));
                        }
                        model
                            .tab()
                            .unwrap()
                            .tree
                            .leaves()
                            .into_iter()
                            .cloned()
                            .collect::<Vec<_>>()
                    };
                    assert_eq!(leaves.len(), panes);
                    browser.retire_profile_panes();
                    let mut mounted = Vec::with_capacity(panes);
                    for leaf in leaves {
                        let (backend, layout, pane) = make_terminal_fixture();
                        let (tx, rx) = futures::channel::mpsc::unbounded();
                        let view = cx.new(|cx| {
                            TerminalView::embedded(
                                backend,
                                layout,
                                pane,
                                super::terminal::appearance(),
                                rx,
                                cx,
                            )
                        });
                        let target = super::Target {
                            directory: None,
                            source: Ok(connection.tmux_socket().to_owned()),
                            connection: Some(connection.clone()),
                            leaf: leaf.clone(),
                        };
                        let live = cx.new(|_| {
                            super::terminal::LiveTerminal::bench_attached_target(
                                target,
                                view.clone(),
                            )
                        });
                        browser.terminals.insert(leaf.id, live);
                        mounted.push((view, tx));
                    }
                    cx.notify();
                    mounted
                })
                .unwrap()
        }

        fn sum_paints(views: &[CleanPane], vcx: &VisualTestContext) -> usize {
            views
                .iter()
                .map(|(view, _)| view.read_with(vcx, |v, _| v.paint_count()))
                .sum()
        }

        fn reset_paints(views: &[CleanPane], vcx: &VisualTestContext) {
            for (view, _) in views {
                view.read_with(vcx, |v, _| v.reset_paint_count());
            }
        }

        fn wait_quiet(
            vcx_a: &mut VisualTestContext,
            vcx_b: &mut VisualTestContext,
            mut check: impl FnMut(&VisualTestContext, &VisualTestContext) -> bool,
        ) {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                vcx_a.run_until_parked();
                vcx_b.run_until_parked();
                if check(vcx_a, vcx_b) {
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for bound roster update"
                );
                std::thread::yield_now();
            }
        }

        const REG_ID: &str = "019a7b201f007a528b136c4d2e9f0a17";
        let mut cx = TestAppContext::single();
        let core_a = super::tests::FakeCore::start("storm-a");
        let core_b = super::tests::FakeCore::start("storm-b");
        route_default_core(&core_a);
        route_default_core(&core_b);
        core_a.route(
            "GET",
            "/api/agents",
            super::tests::FakeReply::ok(serde_json::json!({
                "items": [{
                    "name": "worker",
                    "registration_id": REG_ID,
                    "online": true,
                    "state": "idle",
                }]
            })),
        );
        core_b.route(
            "GET",
            "/api/agents",
            super::tests::FakeReply::ok(serde_json::json!({
                "items": [{
                    "name": "other",
                    "registration_id": "019a7b201f007a528b136c4d2e9f0a18",
                    "online": true,
                    "state": "idle",
                }]
            })),
        );
        core_a.enable_peer_stream();
        core_b.enable_peer_stream();

        let (dir_a, win_a, mut vcx_a) = open_bound_browser(&core_a, true, &mut cx);
        let (dir_b, win_b, mut vcx_b) = open_bound_browser(&core_b, true, &mut cx);

        let views_a = mount_clean_terminals(win_a, &mut vcx_a, CLEAN_PANES);
        let views_b = mount_clean_terminals(win_b, &mut vcx_b, CLEAN_PANES);
        // Two warm draws install initial screens, stabilize LiveTerminal appearance/quiet_end,
        // and establish cached pane cards before measurement.
        draw_frame(&mut vcx_a, true);
        draw_frame(&mut vcx_b, true);
        draw_frame(&mut vcx_a, false);
        draw_frame(&mut vcx_b, false);
        vcx_a.run_until_parked();
        vcx_b.run_until_parked();
        for (i, (view, _)) in views_a.iter().enumerate() {
            assert!(
                view.read_with(&vcx_a, |v, _| v.paint_count()) > 0,
                "warm draw must paint mounted clean terminal pane {i} in window A"
            );
        }
        for (i, (view, _)) in views_b.iter().enumerate() {
            assert!(
                view.read_with(&vcx_b, |v, _| v.paint_count()) > 0,
                "warm draw must paint mounted clean terminal pane {i} in window B"
            );
        }

        wait_quiet(&mut vcx_a, &mut vcx_b, |va, vb| {
            let a_ready = win_a
                .read_with(va, |b, _| {
                    b.active_agents().is_some_and(|a| a.observed_seq() > 0)
                })
                .unwrap();
            let b_ready = win_b
                .read_with(vb, |b, _| {
                    b.active_agents().is_some_and(|a| a.observed_seq() > 0)
                })
                .unwrap();
            let stream_open = core_a
                .requests()
                .iter()
                .any(|r| r.path.starts_with("/api/stream"));
            a_ready && b_ready && stream_open
        });
        // Settle the stream past its initial hello read before timing incremental updates.
        for warm_state in ["busy", "idle"] {
            let expected = super::agent_status::AgentState::from_runtime(warm_state);
            let seq_before = win_a
                .read_with(&vcx_a, |b, _| b.active_agents().unwrap().observed_seq())
                .unwrap();
            core_a.push_event(
                "agent.state",
                &serde_json::json!({
                    "agent": "worker",
                    "registration_id": REG_ID,
                    "state": warm_state,
                    "current_issue": null,
                }),
            );
            wait_quiet(&mut vcx_a, &mut vcx_b, |va, _| {
                win_a
                    .read_with(va, |b, _| {
                        let a = b.active_agents().unwrap();
                        a.observed_seq() > seq_before && a.get("worker").state == expected
                    })
                    .unwrap()
            });
        }
        vcx_a.run_until_parked();
        vcx_b.run_until_parked();

        win_a
            .read_with(&vcx_a, |b, _| b.render_count.store(0, Ordering::Relaxed))
            .unwrap();
        win_b
            .read_with(&vcx_b, |b, _| b.render_count.store(0, Ordering::Relaxed))
            .unwrap();
        reset_paints(&views_a, &vcx_a);
        reset_paints(&views_b, &vcx_b);
        let agents_reads_before = core_a
            .requests()
            .iter()
            .filter(|r| r.method == "GET" && r.path == "/api/agents")
            .count();

        let t0 = Instant::now();
        for step in 0..20usize {
            let state = if step.is_multiple_of(2) { "busy" } else { "idle" };
            let expected = super::agent_status::AgentState::from_runtime(state);
            let seq_before = win_a
                .read_with(&vcx_a, |b, _| b.active_agents().unwrap().observed_seq())
                .unwrap();
            core_a.push_event(
                "agent.state",
                &serde_json::json!({
                    "agent": "worker",
                    "registration_id": REG_ID,
                    "state": state,
                    "current_issue": null,
                }),
            );
            wait_quiet(&mut vcx_a, &mut vcx_b, |va, _| {
                win_a
                    .read_with(va, |b, _| {
                        let a = b.active_agents().unwrap();
                        a.observed_seq() > seq_before && a.get("worker").state == expected
                    })
                    .unwrap()
            });
        }
        let sse_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let sse_renders_a = win_a
            .read_with(&vcx_a, |b, _| b.render_count.load(Ordering::Relaxed))
            .unwrap();
        let sse_renders_b = win_b
            .read_with(&vcx_b, |b, _| b.render_count.load(Ordering::Relaxed))
            .unwrap();
        let sse_paints_a = sum_paints(&views_a, &vcx_a);
        let sse_paints_b = sum_paints(&views_b, &vcx_b);
        let sse_agents_reads = core_a
            .requests()
            .iter()
            .filter(|r| r.method == "GET" && r.path == "/api/agents")
            .count()
            .saturating_sub(agents_reads_before);
        emit_perf(
            "perf_r2_fleet_sidebar_and_status/multi_window_sse_20_updates",
            0,
            &[sse_ms],
            serde_json::json!({
                "updates": 20,
                "clean_panes_per_window": CLEAN_PANES,
                "renders_window_a": sse_renders_a,
                "renders_window_b": sse_renders_b,
                "terminal_paints_window_a": sse_paints_a,
                "terminal_paints_window_b": sse_paints_b,
                "agents_reads": sse_agents_reads,
            }),
        );

        win_a
            .read_with(&vcx_a, |b, _| b.render_count.store(0, Ordering::Relaxed))
            .unwrap();
        win_b
            .read_with(&vcx_b, |b, _| b.render_count.store(0, Ordering::Relaxed))
            .unwrap();
        reset_paints(&views_a, &vcx_a);
        reset_paints(&views_b, &vcx_b);

        let t1 = Instant::now();
        for _ in 0..20usize {
            let seq_before = win_a
                .read_with(&vcx_a, |b, _| b.active_agents().unwrap().observed_seq())
                .unwrap();
            core_a.push_event("resync", &serde_json::json!({}));
            wait_quiet(&mut vcx_a, &mut vcx_b, |va, _| {
                win_a
                    .read_with(va, |b, _| {
                        b.active_agents().unwrap().observed_seq() > seq_before
                    })
                    .unwrap()
            });
        }
        let poll_ms = t1.elapsed().as_secs_f64() * 1000.0;
        let poll_renders_a = win_a
            .read_with(&vcx_a, |b, _| b.render_count.load(Ordering::Relaxed))
            .unwrap();
        let poll_renders_b = win_b
            .read_with(&vcx_b, |b, _| b.render_count.load(Ordering::Relaxed))
            .unwrap();
        let poll_paints_a = sum_paints(&views_a, &vcx_a);
        let poll_paints_b = sum_paints(&views_b, &vcx_b);
        emit_perf(
            "perf_r2_fleet_sidebar_and_status/multi_window_unchanged_20_polls",
            0,
            &[poll_ms],
            serde_json::json!({
                "polls": 20,
                "clean_panes_per_window": CLEAN_PANES,
                "renders_window_a": poll_renders_a,
                "renders_window_b": poll_renders_b,
                "terminal_paints_window_a": poll_paints_a,
                "terminal_paints_window_b": poll_paints_b,
            }),
        );

        close_browser(win_a, &mut vcx_a);
        close_browser(win_b, &mut vcx_b);
        drop(views_a);
        drop(views_b);
        drop(core_a);
        drop(core_b);
        drop(dir_a);
        drop(dir_b);
    }
}

fn run_listing_show_bench(prefix: &str) {
    use std::hint::black_box;

    for n in [50usize, 500, 1000] {
        for (author_kind, distinct_authors) in [("1_author", 1usize), ("n_authors", n)] {
            let entries: Vec<super::views::BenchListingEntry> = (0..n)
                .map(|i| {
                    let a = i % distinct_authors;
                    super::views::BenchListingEntry {
                        key: format!("{:032x}", i + 1),
                        title: format!("Document title {i:04}"),
                        who: format!("agent-{a:04}"),
                        author: format!("{:032x}", a + 1),
                        at: 1_700_000_000.0 + i as f64,
                        tag: i.is_multiple_of(5).then_some("new"),
                        pinned: false,
                        archived: false,
                        rows: Some(100 + i),
                        about: format!("about item {i}"),
                        line: Some(format!("Summary for entry {i}")),
                    }
                })
                .collect();
            let filter = super::views::BenchListingFilter::default();
            let warmups = 3;
            let runs = 15;
            let iters_per_run = 10;
            let mut samples = Vec::with_capacity(runs);
            for iter in 0..(warmups + runs) {
                let t0 = Instant::now();
                for _ in 0..iters_per_run {
                    let shown = super::views::bench_listing_show(&entries, &filter);
                    assert_eq!(shown.rows.len(), n);
                    assert_eq!(shown.agents.len(), distinct_authors);
                    black_box(shown.rows.len());
                }
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                if iter >= warmups {
                    samples.push(ms);
                }
            }
            emit_perf(
                &format!("{prefix}/listing_show_{n}_{author_kind}"),
                warmups,
                &samples,
                serde_json::json!({
                    "rows": n,
                    "distinct_authors": distinct_authors,
                    "iters_per_run": iters_per_run,
                }),
            );
        }
    }
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_fleet_views_and_startup() {
    use std::time::Duration;

    // 1) Plans: without_plan + warm 900x480 draw at 25, 250, 1000; keep_read at 0, 200, 1000.
    for n in [25usize, 250, 1000] {
        let samples = super::views::plans_bench::without_plan_ms(n, 3, 15, 20);
        emit_perf(
            &format!("perf_r2_fleet_views_and_startup/plans_without_plan_{n}"),
            3,
            &samples,
            serde_json::json!({ "agents": n, "iters_per_run": 20 }),
        );

        let draw_samples = super::views::plans_bench::warm_draw_900x480_ms(n, 5, 30);
        emit_perf(
            &format!("perf_r2_fleet_views_and_startup/plans_warm_draw_900x480_{n}"),
            5,
            &draw_samples,
            serde_json::json!({ "agents": n, "frames": 30 }),
        );
    }
    for closed in [0usize, 200, 1000] {
        let samples = super::views::plans_bench::keep_read_ms(closed, 3, 20);
        emit_perf(
            &format!("perf_r2_fleet_views_and_startup/plans_keep_read_{closed}_closed"),
            3,
            &samples,
            serde_json::json!({ "closed_items": closed }),
        );
    }

    // 2) Listing/Sheets: listing::show at 50, 500, 1000 (1 vs N authors) + Sheets catalog clone.
    run_listing_show_bench("perf_r2_fleet_views_and_startup");
    {
        let samples = super::views::sheets_bench_catalog_clone_ms(1000, 3, 15, 10);
        emit_perf(
            "perf_r2_fleet_views_and_startup/sheets_poll_catalog_clone_1000",
            3,
            &samples,
            serde_json::json!({ "records": 1000, "iters_per_run": 10 }),
        );
    }

    // 3) Conversation: 50 newest + 0, 450, 1950 earlier (512 B text), warm draw + poll cost.
    {
        use super::views::conversation_bench;
        for earlier in [0usize, 450, 1950] {
            let draw_samples = conversation_bench::warm_open_redraw_ms(earlier, 5, 30);
            let draw_case = format!(
                "perf_r2_fleet_views_and_startup/conversation_warm_redraw_{earlier}_earlier"
            );
            emit_perf(
                &draw_case,
                5,
                &draw_samples,
                serde_json::json!({ "newest": 50, "earlier": earlier, "frames": 30 }),
            );

            let poll_samples = conversation_bench::poll_receive_unsettled_ms(earlier, 3, 15, 10);
            let poll_case = format!(
                "perf_r2_fleet_views_and_startup/conversation_poll_receive_unsettled_{earlier}_earlier"
            );
            emit_perf(
                &poll_case,
                3,
                &poll_samples,
                serde_json::json!({
                    "newest": 50,
                    "earlier": earlier,
                    "iters_per_run": 10,
                }),
            );
        }
    }

    // 4) Team: 60 and 600 agents (N/6 swarms) warm draw.
    for n in [60usize, 600] {
        for (grouping, by_swarm) in [("folder", false), ("swarm", true)] {
            let samples = super::views::team_bench_warm_draw_ms(n, by_swarm, 5, 30);
            emit_perf(
                &format!("perf_r2_fleet_views_and_startup/team_warm_draw_{n}_{grouping}"),
                5,
                &samples,
                serde_json::json!({
                    "agents": n,
                    "swarms": n / 6,
                    "grouping": grouping,
                    "frames": 30,
                }),
            );
        }
    }

    // 5) Headless startup: Browser::open to first draw completion on 1 tab vs 5x20 tabs.
    for (label, workspaces, tabs_per_ws) in [("1_tab", 1usize, 1usize), ("5x20_tabs", 5, 20)] {
        let dir = tempfile::tempdir().unwrap();
        drop(agent_interface_store::Store::open_or_create(dir.path()).unwrap());
        let mut store = agent_interface_store::Store::open_existing_writable(dir.path()).unwrap();
        let mut base = store.load().unwrap();
        let mut model = base.model().clone();
        let cwd = dir.path().to_string_lossy().into_owned();
        for w in 0..workspaces {
            if w == 0 {
                model.rename_workspace("Workspace 1");
            } else {
                model.add_workspace(format!("Workspace {}", w + 1));
            }
            for t in 0..tabs_per_ws {
                model.add_tab(Some(format!("Tab {}", t + 1)), cwd.clone(), true);
            }
        }
        model.choose_workspace(&model.workspaces[0].id.clone());
        assert!(!store.save(&mut base, &model).unwrap().conflict);
        drop(store);

        let warmups = 1;
        let runs = 5;
        let mut samples = Vec::with_capacity(runs);
        for iter in 0..(warmups + runs) {
            let mut cx = TestAppContext::single();
            cx.executor().allow_parking();
            super::settings::Settings::default().apply();
            cx.update(super::scenarios::register_app_actions);
            let dir_path = dir.path().to_owned();
            let t0 = Instant::now();
            let window = cx.open_window(gpui::size(px(1200.0), px(800.0)), move |_, cx| {
                let mut browser = super::Browser {
                    source: Some(Err("no tmux".into())),
                    navigation: Some(cx.focus_handle()),
                    profile_client: Some(Err(())),
                    ..super::Browser::default()
                };
                browser.open(Some(dir_path), cx);
                browser
            });
            let mut vcx = gpui::VisualTestContext::from_window(window.into(), &cx);
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                vcx.run_until_parked();
                let loaded = window
                    .read_with(&vcx, |browser, _| {
                        !browser.loading && browser.layout.is_some()
                    })
                    .unwrap();
                if loaded {
                    break;
                }
                assert!(Instant::now() < deadline, "timed out waiting for startup");
                std::thread::yield_now();
            }
            draw_frame(&mut vcx, true);
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            if iter >= warmups {
                samples.push(ms);
            }
            super::scenarios::close_browser(window, &mut vcx);
        }
        emit_perf(
            &format!("perf_r2_fleet_views_and_startup/headless_startup_{label}"),
            warmups,
            &samples,
            serde_json::json!({
                "workspaces": workspaces,
                "tabs_per_workspace": tabs_per_ws,
                "total_tabs": workspaces * tabs_per_ws,
            }),
        );
    }
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_conversation_breakdown() {
    use super::views::conversation_bench::warm_open_redraw_breakdown;

    let warmups = 5;
    let frames = 15;
    for (earlier, body_len) in [(0, 512), (450, 512), (450, 1), (1950, 512), (1950, 1)] {
        let b = warm_open_redraw_breakdown(earlier, body_len, warmups, frames);
        let case = format!("perf_r2_conversation_breakdown/earlier_{earlier}_len_{body_len}");
        emit_perf(
            &case,
            warmups,
            &b.total_ms,
            serde_json::json!({
                "newest": 50,
                "earlier": earlier,
                "body_len": body_len,
                "frames": frames,
                "total_ms": median_ms(&b.total_ms),
                "panel_ms": median_ms(&b.panel_ms),
                "entries_ms": median_ms(&b.entries_ms),
                "images_ms": median_ms(&b.images_ms),
                "layout_shape_paint_ms": median_ms(&b.layout_shape_paint_ms),
                "selection_parts_total": b.selection_parts_total,
                "selection_parts_with_bounds": b.selection_parts_with_bounds,
                "selection_parts_in_viewport": b.selection_parts_in_viewport,
            }),
        );
    }
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_listing_show() {
    run_listing_show_bench("perf_r2_listing_show");
}
