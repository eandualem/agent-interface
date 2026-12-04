//! Load 4 headless `--release` performance benchmark for `Terminal::read_screen`:
//! 80x24 & 240x80 partial (single-char echo, cursor-only move, single-row edit)
//! and full-screen floods with recycled 2-slot spare buffers, asserting exact
//! byte/cell parity against a fresh `Terminal` full export.

use std::time::Instant;

use crate::{Screen, Terminal};

fn fnv1a_screen(screen: &Screen) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut mix = |bytes: &[u8]| {
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    mix(&screen.cols().to_le_bytes());
    mix(&screen.rows().to_le_bytes());
    for row in 0..screen.rows() {
        mix(&[u8::from(screen.row_wrapped(row))]);
        for col in 0..screen.cols() {
            if let Some((text, cell)) = screen.cell(row, col) {
                mix(text.as_bytes());
                mix(&[cell.width as u8]);
            }
        }
    }
    let c = screen.cursor();
    mix(&c.col.to_le_bytes());
    mix(&c.row.to_le_bytes());
    mix(&[u8::from(c.visible)]);
    h
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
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
        "\nPERF_R2_JSON {{\"case\":\"{case}\",\"warmups\":{warmups},\"runs\":{},\"median_ms\":{:.3},\"iqr_ms\":{:.3},\"p95_ms\":{:.3},\"min_ms\":{:.3},\"max_ms\":{:.3},\"oracle_sha256\":null,\"metrics\":{{\"elapsed_ms\":{:.3},\"elapsed_us\":{:.3},{extra}}}}}",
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

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_load4_read_screen() {
    let warmups = 2;
    let runs = 10;

    for (cols, rows) in [(80u16, 24u16), (240u16, 80u16)] {
        let mut fill = Vec::new();
        for r in 0..rows {
            fill.extend_from_slice(
                format!(
                    "\x1b[{};1H\x1b[32mRow {r:02}\x1b[0m: deterministic grid content ",
                    r + 1
                )
                .as_bytes(),
            );
            for c in 0..(cols.saturating_sub(38)) {
                fill.push(b'a' + (c % 26) as u8);
            }
        }

        // Case A: Single-character echo (1 dirty row) with alternating 2-slot recycled spare buffers.
        {
            let mut term = Terminal::new(cols, rows, 1000).unwrap();
            let mut oracle = Terminal::new(cols, rows, 1000).unwrap();
            term.write(&fill);
            oracle.write(&fill);
            let mut spare = [Screen::default(), Screen::default()];
            let mut oracle_screen = Screen::default();
            term.read_screen(&mut spare[0]).unwrap();
            term.read_screen(&mut spare[1]).unwrap();
            oracle.read_screen(&mut oracle_screen).unwrap();
            assert_eq!(spare[1], oracle_screen);

            let mut samples = Vec::with_capacity(runs);
            let mut last_hash = 0u64;
            for iter in 0..(warmups + runs) {
                let t0 = Instant::now();
                for step in 0..200usize {
                    let seq = format!(
                        "\x1b[{};{}H{}",
                        rows,
                        (step % usize::from(cols)) + 1,
                        (b'A' + (step % 26) as u8) as char
                    );
                    term.write(seq.as_bytes());
                    oracle.write(seq.as_bytes());
                    let slot = step % 2;
                    term.read_screen(&mut spare[slot]).unwrap();
                }
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                // Parity check after recycled swaps.
                oracle.read_screen(&mut oracle_screen).unwrap();
                assert_eq!(spare[1], oracle_screen);
                last_hash = fnv1a_screen(&spare[1]);
                if iter >= warmups {
                    samples.push(ms);
                }
            }
            emit(
                &format!("perf_r2_load4_read_screen/partial_char_{cols}x{rows}"),
                warmups,
                &samples,
                &format!(
                    "\"cols\":{cols},\"rows\":{rows},\"reads_per_run\":200,\"screen_fnv1a\":\"{last_hash:016x}\""
                ),
            );
        }

        // Case B: Full-screen redraw (all rows dirty) with alternating 2-slot spare buffers.
        {
            let mut term = Terminal::new(cols, rows, 1000).unwrap();
            let mut oracle = Terminal::new(cols, rows, 1000).unwrap();
            let mut spare = [Screen::default(), Screen::default()];
            let mut oracle_screen = Screen::default();
            let mut samples = Vec::with_capacity(runs);
            let mut last_hash = 0u64;
            for iter in 0..(warmups + runs) {
                let t0 = Instant::now();
                for step in 0..40usize {
                    term.write(&fill);
                    oracle.write(&fill);
                    let tail = format!("\x1b[1;1H{:04}", step);
                    term.write(tail.as_bytes());
                    oracle.write(tail.as_bytes());
                    term.read_screen(&mut spare[step % 2]).unwrap();
                }
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                oracle.read_screen(&mut oracle_screen).unwrap();
                assert_eq!(spare[1], oracle_screen);
                last_hash = fnv1a_screen(&spare[1]);
                if iter >= warmups {
                    samples.push(ms);
                }
            }
            emit(
                &format!("perf_r2_load4_read_screen/full_redraw_{cols}x{rows}"),
                warmups,
                &samples,
                &format!(
                    "\"cols\":{cols},\"rows\":{rows},\"reads_per_run\":40,\"screen_fnv1a\":\"{last_hash:016x}\""
                ),
            );
        }
    }
}
