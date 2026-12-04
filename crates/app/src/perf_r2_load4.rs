//! Load 4 headless `--release` performance benchmarks in `agent-interface-app`:
//! - `perf_r2_load4_write_until_wrap`: 20 MiB SGR-heavy color + 20 MiB plain ASCII
//!   through `stream::write_until_wrap` asserting zero capture breaks and full
//!   visible cell/style/cursor SHA-256 parity.
//! - `perf_r2_load4_hidden_panes`: real `Panes` on an unswept private `TmuxServer`
//!   streaming 500 colored lines while hidden (`set_visible(false)`), counting
//!   wake callbacks and delivered `take_update()` snapshots until a standalone
//!   non-echoable marker line, then revealing and verifying the complete screen.

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use agent_interface_term::{Attributes, Color, Screen, Terminal};
use agent_interface_test_support::TmuxServer;
use agent_interface_tmux::connection;
use serde_json::json;

use crate::{
    panes::Panes,
    perf_r2_common::{emit_report, sha256_hex},
    stream::write_until_wrap,
};

fn build_sgr_payload(bytes: usize) -> Vec<u8> {
    let unit = b"\x1b[38;5;196mERR\x1b[0m \x1b[1;34mfn\x1b[0m \x1b[32mprocess\x1b[0m(\x1b[33mx\x1b[0m: u64) -> \x1b[36mResult\x1b[0m\r\n";
    let mut out = Vec::with_capacity(bytes + unit.len());
    while out.len() < bytes {
        out.extend_from_slice(unit);
    }
    out.truncate(bytes);
    out
}

fn build_ascii_payload(bytes: usize) -> Vec<u8> {
    let unit = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ line output\r\n";
    let mut out = Vec::with_capacity(bytes + unit.len());
    while out.len() < bytes {
        out.extend_from_slice(unit);
    }
    out.truncate(bytes);
    out
}

fn push_color(bytes: &mut Vec<u8>, color: Color) {
    match color {
        Color::Default => bytes.push(0),
        Color::Palette(p) => {
            bytes.push(1);
            bytes.push(p);
        }
        Color::Rgb(r, g, b) => {
            bytes.push(2);
            bytes.extend_from_slice(&[r, g, b]);
        }
    }
}

fn attrs_bits(attrs: Attributes) -> u8 {
    let flags = [
        Attributes::BOLD,
        Attributes::FAINT,
        Attributes::ITALIC,
        Attributes::BLINK,
        Attributes::INVERSE,
        Attributes::INVISIBLE,
        Attributes::STRIKETHROUGH,
        Attributes::OVERLINE,
    ];
    let mut mask = 0u8;
    for (bit, flag) in flags.into_iter().enumerate() {
        if attrs.contains(flag) {
            mask |= 1u8 << bit;
        }
    }
    mask
}

/// Canonical digest over every visible cell (text, width, fg/bg colors,
/// underline, attributes), row-wrap flag, and cursor/mode state.
fn screen_digest(screen: &Screen, include_history_meta: bool) -> String {
    let mut bytes =
        Vec::with_capacity(usize::from(screen.cols()) * usize::from(screen.rows()) * 12);
    bytes.extend_from_slice(&screen.cols().to_le_bytes());
    bytes.extend_from_slice(&screen.rows().to_le_bytes());
    for row in 0..screen.rows() {
        bytes.push(u8::from(screen.row_wrapped(row)));
        for col in 0..screen.cols() {
            if let Some((text, cell)) = screen.cell(row, col) {
                bytes.extend_from_slice(&(text.len() as u32).to_le_bytes());
                bytes.extend_from_slice(text.as_bytes());
                bytes.push(cell.width as u8);
                push_color(&mut bytes, cell.style.foreground);
                push_color(&mut bytes, cell.style.background);
                bytes.push(cell.style.underline as u8);
                bytes.push(attrs_bits(cell.style.attributes));
            }
        }
    }
    let c = screen.cursor();
    bytes.extend_from_slice(&c.col.to_le_bytes());
    bytes.extend_from_slice(&c.row.to_le_bytes());
    bytes.push(u8::from(c.visible));
    bytes.push(u8::from(screen.cursor_in_viewport()));
    bytes.push(u8::from(screen.mouse_input()));
    if include_history_meta {
        bytes.extend_from_slice(&(screen.top() as u64).to_le_bytes());
        bytes.extend_from_slice(&(screen.first() as u64).to_le_bytes());
        bytes.extend_from_slice(&screen.history_epoch().to_le_bytes());
    }
    sha256_hex(&bytes)
}

fn screen_rows_text(screen: &Screen) -> Vec<String> {
    let mut rows = Vec::with_capacity(usize::from(screen.rows()));
    for row in 0..screen.rows() {
        let mut line = String::with_capacity(usize::from(screen.cols()));
        for col in 0..screen.cols() {
            if let Some((text, _)) = screen.cell(row, col) {
                line.push_str(text);
            }
        }
        rows.push(line.trim_end().to_owned());
    }
    rows
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_load4_write_until_wrap() {
    let size = 20 * 1024 * 1024;
    let sgr = build_sgr_payload(size);
    let ascii = build_ascii_payload(size);
    let chunk = 64 * 1024;
    let warmups = 1;
    let runs = 5;

    for (label, payload) in [("sgr_color_20mib", &sgr), ("plain_ascii_20mib", &ascii)] {
        let mut samples = Vec::with_capacity(runs);
        let mut digest = String::new();
        for iter in 0..(warmups + runs) {
            let mut term = Terminal::new(120, 40, 1000).unwrap();
            let t0 = Instant::now();
            for part in payload.chunks(chunk) {
                let (fed, needs_capture) = write_until_wrap(&mut term, part).unwrap();
                assert!(
                    !needs_capture,
                    "pure streaming control {label} unexpectedly required capture recovery"
                );
                assert_eq!(fed, part.len());
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            let mut screen = Screen::default();
            term.read_screen(&mut screen).unwrap();
            let sha = screen_digest(&screen, true);
            if digest.is_empty() {
                digest = sha;
            } else {
                assert_eq!(digest, sha, "non-deterministic screen digest on {label}");
            }
            if iter >= warmups {
                samples.push(ms);
            }
        }
        emit_report(
            &format!("perf_r2_load4_write_until_wrap/{label}"),
            warmups,
            &samples,
            json!({
                "payload_bytes": payload.len(),
                "chunk_bytes": chunk,
                "capture_breaks": 0,
                "screen_sha256": digest,
            }),
        );
    }
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_load4_hidden_panes() {
    let server = TmuxServer::start_unswept().unwrap();
    let socket = server.socket().unwrap();
    let conn = connection::connect(&socket, TmuxServer::SESSION).unwrap();
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_cb = Arc::clone(&wakes);
    let panes = Panes::start(conn.client, &socket, &conn.layout, 1000, move || {
        wakes_cb.fetch_add(1, Ordering::Relaxed);
    })
    .unwrap();
    // Require initial frame readiness before hiding.
    let mut initial_ready = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Some(upd) = panes.take_update()
            && !upd.screens.is_empty()
        {
            initial_ready = true;
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(initial_ready, "initial pane frame did not arrive within 5s");

    // Hide the pane, stream 500 colored lines into its private tmux session,
    // and stop on a standalone marker assembled so the command echo cannot match.
    // Trailing `sleep 60` holds the terminal cleanly at the marker boundary without
    // racing an asynchronous shell prompt redraw.
    const GENERATED_LINES: usize = 500;
    const MARKER: &str = "HIDDEN_MARKER_END";
    panes.set_visible(false);
    wakes.store(0, Ordering::Relaxed);
    let t0 = Instant::now();
    server
        .run(&[
            "send-keys",
            "-t",
            TmuxServer::SESSION,
            "i=0; while [ $i -lt 500 ]; do printf '\\033[32mline-%04d\\033[0m\\n' $i; i=$((i+1)); done; printf 'HIDDEN_%s_END\\n' 'MARKER'; sleep 60",
            "Enter",
        ])
        .unwrap();
    // Poll tmux capture-pane on the private server until the standalone marker appears.
    let mut generator_done = false;
    let done_deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < done_deadline {
        if let Ok(cap) = server.run(&["capture-pane", "-p", "-t", TmuxServer::SESSION]) {
            let has_marker = cap.lines().any(|line| line.trim() == MARKER);
            let has_last_line = cap.lines().any(|line| line.trim() == "line-0499");
            if has_marker && has_last_line {
                generator_done = true;
                break;
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        generator_done,
        "hidden pane generator did not reach standalone marker within 15s"
    );
    thread::sleep(Duration::from_millis(100));
    let hidden_wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let hidden_wakes = wakes.load(Ordering::Relaxed);
    let mut hidden_screen_updates = 0usize;
    while let Some(upd) = panes.take_update() {
        if !upd.screens.is_empty() {
            hidden_screen_updates += 1;
        }
    }

    // Reveal the pane and require a bounded frame containing both the final
    // numbered line and the standalone marker line.
    panes.set_visible(true);
    let mut revealed_screen: Option<Screen> = None;
    let reveal_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < reveal_deadline {
        if let Some(upd) = panes.take_update() {
            for (_, screen) in upd.screens {
                let rows = screen_rows_text(&screen);
                if rows.iter().any(|r| r == MARKER) && rows.iter().any(|r| r == "line-0499") {
                    revealed_screen = Some(screen);
                }
            }
            if revealed_screen.is_some() {
                break;
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
    let final_screen = revealed_screen
        .expect("revealed pane did not render standalone marker and line-0499 within 5s");
    let final_sha = screen_digest(&final_screen, false);
    let reveal_wakes = wakes.load(Ordering::Relaxed) - hidden_wakes;
    emit_report(
        "perf_r2_load4_hidden_panes",
        0,
        &[hidden_wall_ms],
        json!({
            "generated_lines": GENERATED_LINES,
            "hidden_wakes": hidden_wakes,
            "hidden_screen_updates": hidden_screen_updates,
            "reveal_wakes": reveal_wakes,
            "sha256": final_sha,
        }),
    );
}
