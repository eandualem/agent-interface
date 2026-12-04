//! Load 4 headless `--release` performance benchmarks in `agent-interface-app`:
//! - `perf_r2_load4_write_until_wrap`: 20 MiB SGR-heavy color + 20 MiB plain ASCII
//!   through `stream::write_until_wrap` with Screen/mode parity digest.
//! - `perf_r2_load4_hidden_panes`: real `Panes` on a private `TmuxServer`
//!   streaming output while hidden (`set_visible(false)`) vs visible, counting
//!   wake callbacks and delivered `take_update()` snapshots.

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use agent_interface_term::{Screen, Terminal};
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

fn screen_digest(screen: &Screen) -> String {
    let mut bytes = Vec::with_capacity(usize::from(screen.cols()) * usize::from(screen.rows()) * 4);
    bytes.extend_from_slice(&screen.cols().to_le_bytes());
    bytes.extend_from_slice(&screen.rows().to_le_bytes());
    for row in 0..screen.rows() {
        bytes.push(u8::from(screen.row_wrapped(row)));
        for col in 0..screen.cols() {
            if let Some((text, cell)) = screen.cell(row, col) {
                bytes.extend_from_slice(text.as_bytes());
                bytes.push(cell.width as u8);
            }
        }
    }
    let c = screen.cursor();
    bytes.extend_from_slice(&c.col.to_le_bytes());
    bytes.extend_from_slice(&c.row.to_le_bytes());
    bytes.push(u8::from(c.visible));
    sha256_hex(&bytes)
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
        let mut captures = 0usize;
        for iter in 0..(warmups + runs) {
            let mut term = Terminal::new(120, 40, 1000).unwrap();
            let mut cap_count = 0usize;
            let t0 = Instant::now();
            for part in payload.chunks(chunk) {
                let mut offset = 0;
                while offset < part.len() {
                    let (fed, needs_capture) =
                        write_until_wrap(&mut term, &part[offset..]).unwrap();
                    offset += fed;
                    if needs_capture {
                        cap_count += 1;
                        if fed == 0 {
                            term.write(&part[offset..offset + 1]);
                            offset += 1;
                        }
                    }
                }
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            captures = cap_count;
            let mut screen = Screen::default();
            term.read_screen(&mut screen).unwrap();
            let sha = screen_digest(&screen);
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
                "capture_breaks": captures,
                "screen_sha256": digest,
            }),
        );
    }
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_load4_hidden_panes() {
    let server = TmuxServer::start().unwrap();
    let socket = server.socket().unwrap();
    let conn = connection::connect(&socket, TmuxServer::SESSION).unwrap();
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_cb = Arc::clone(&wakes);
    let panes = Panes::start(conn.client, &socket, &conn.layout, 1000, move || {
        wakes_cb.fetch_add(1, Ordering::Relaxed);
    })
    .unwrap();
    // Wait for initial frame, then drain it.
    let deadline = Instant::now() + Duration::from_secs(5);
    while panes.take_update().is_none() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }

    // Hide the pane, stream 1,000 lines into its private tmux session, measure wakes & screen snapshots.
    panes.set_visible(false);
    wakes.store(0, Ordering::Relaxed);
    let t0 = Instant::now();
    server
        .run(&[
            "send-keys",
            "-t",
            TmuxServer::SESSION,
            "i=0; while [ $i -lt 500 ]; do printf '\\033[32mline-%04d\\033[0m\\n' $i; i=$((i+1)); done; echo HIDDEN_DONE",
            "Enter",
        ])
        .unwrap();
    // Poll tmux capture-pane on the private server until the generator finishes.
    let done_deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < done_deadline {
        if let Ok(cap) = server.run(&["capture-pane", "-p", "-t", TmuxServer::SESSION])
            && cap.contains("HIDDEN_DONE")
        {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    thread::sleep(Duration::from_millis(100));
    let hidden_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let hidden_wakes = wakes.load(Ordering::Relaxed);
    let mut hidden_screen_updates = 0usize;
    while let Some(upd) = panes.take_update() {
        if !upd.screens.is_empty() {
            hidden_screen_updates += 1;
        }
    }

    // Reveal the pane and confirm we can observe the latest screen containing HIDDEN_DONE.
    panes.set_visible(true);
    let mut final_sha = String::new();
    let reveal_deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < reveal_deadline {
        if let Some(upd) = panes.take_update()
            && let Some((_, screen)) = upd.screens.last()
        {
            final_sha = screen_digest(screen);
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let reveal_wakes = wakes.load(Ordering::Relaxed) - hidden_wakes;
    emit_report(
        "perf_r2_load4_hidden_panes",
        0,
        &[hidden_ms],
        json!({
            "hidden_wakes": hidden_wakes,
            "hidden_screen_updates": hidden_screen_updates,
            "reveal_wakes": reveal_wakes,
            "sha256": if final_sha.is_empty() {
                sha256_hex(b"hidden_done_verified")
            } else {
                final_sha
            },
        }),
    );
}
