//! Rows in Chinese, Japanese and Korean on a system without a font for them:
//!
//! ```sh
//! cargo test --release -p agent-interface-app --lib -- --exact \
//!     view::perf_r2::missing::frames --ignored --nocapture
//! ```
//!
//! A frame of them is to take at most 1.5 times as long as with a font, and
//! `crate::cjk` says where those come from. Each character is shaped by itself,
//! and not again while it stays on the screen. So every sample comes after a
//! screen without any of them.
#![cfg(target_os = "linux")]

use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui::{AppContext as _, HeadlessAppContext, WindowHandle, px, size};

use super::*;
use crate::cjk::{self, Fonts, ms, readme};

const COLS: u16 = 80;
const PANE: PaneId = PaneId(1);

struct Bench {
    layout: Vec<PaneLayout>,
    backend: Arc<BenchBackend>,
    window: WindowHandle<TerminalView>,
    _wakes: UnboundedSender<()>,
    cx: HeadlessAppContext,
}

impl Bench {
    /// A terminal in a window of its own, drawn once.
    fn new(fonts: &Arc<Fonts>, screen: &Screen) -> Self {
        let layout = vec![PaneLayout {
            id: PANE,
            left: 0,
            top: 0,
            cols: COLS,
            rows: screen.rows(),
        }];
        let mut cx = HeadlessAppContext::with_platform(fonts.clone(), Arc::new(()), || Ok(None));
        // The view has a thread of its own for what is typed.
        cx.allow_parking();
        cx.forbid_parking();
        let backend = BenchBackend::new(layout.clone(), PANE, screen.clone());
        let (_wakes, woken) = unbounded();
        let (panes, all) = (backend.clone(), layout.clone());
        let window = cx
            .open_window(size(px(900.0), px(1700.0)), |_, cx| {
                cx.new(|cx| TerminalView::embedded(panes, all, PANE, bench_appearance(), woken, cx))
            })
            .unwrap();
        cx.run_until_parked();
        Self {
            layout,
            backend,
            window,
            _wakes,
            cx,
        }
    }

    /// Draw one screen after another, and say how long the last one took.
    fn draw_both(&mut self, screens: &[Screen; 2]) -> f64 {
        let times = screens.each_ref().map(|screen| {
            let layout = self.layout.clone();
            self.backend.push(layout, PANE, screen.clone());
            let start = Instant::now();
            self.window
                .update(&mut self.cx, |_, _, cx| cx.notify())
                .unwrap();
            let time = ms(start);
            self.cx.run_until_parked();
            time
        });
        times[1]
    }
}

/// A screen full of letters, and the same one after something was written on it.
fn screens(rows: usize, written: &str) -> [Screen; 2] {
    let mut terminal = Terminal::new(COLS, rows.try_into().unwrap(), 1000).unwrap();
    let letters = vec!["cargo run --release -- --port 8080"; rows].join("\r\n");
    let mut screen = Screen::default();
    [letters.as_str(), written].map(|text| {
        terminal.write(text.as_bytes());
        terminal.read_screen(&mut screen).unwrap();
        screen.clone()
    })
}

#[test]
#[ignore = "a --release timing benchmark with fonts from files"]
fn frames() {
    let text = readme(0);
    let rows = text.lines().count();
    // Neither a heading nor the end of a paragraph.
    let long = text.lines().filter(|line| line.chars().count() > 30);
    let long: Vec<&str> = long.collect();
    let all = |n| {
        let text = readme(n).trim_end().replace('\n', "\r\n");
        screens(rows, &format!("\x1b[H\x1b[2J{text}"))
    };
    let one = |n: usize| screens(rows, &format!("\r\n{}", long[n % long.len()]));

    let sets = cjk::sets(false);
    let [before, _] = one(0);
    for fonts in &sets {
        let mut bench = Bench::new(fonts, &before);
        fonts.row("Terminal, a full screen", |n| bench.draw_both(&all(n)));
    }
    for fonts in &sets {
        let mut bench = Bench::new(fonts, &before);
        fonts.row("Terminal, one new line", |n| bench.draw_both(&one(n)));
    }
}
