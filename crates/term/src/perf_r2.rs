//! Load 4 headless `--release` performance benchmark for `Terminal::read_screen`:
//! 80x24 & 240x80 partial (single-char echo, cursor-only move, full-row edit)
//! and full-screen floods with recycled 2-slot spare buffers, asserting exact
//! byte/cell/style/cursor parity against a fresh `Terminal` full export.

use std::time::Instant;

use crate::{Attributes, Color, Screen, Terminal};

fn fnv1a_mix_color(mix: &mut impl FnMut(&[u8]), color: Color) {
    match color {
        Color::Default => mix(&[0]),
        Color::Palette(p) => mix(&[1, p]),
        Color::Rgb(r, g, b) => mix(&[2, r, g, b]),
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
                mix(&(text.len() as u32).to_le_bytes());
                mix(text.as_bytes());
                mix(&[cell.width as u8]);
                fnv1a_mix_color(&mut mix, cell.style.foreground);
                fnv1a_mix_color(&mut mix, cell.style.background);
                mix(&[
                    cell.style.underline as u8,
                    attrs_bits(cell.style.attributes),
                ]);
            }
        }
    }
    let c = screen.cursor();
    mix(&c.col.to_le_bytes());
    mix(&c.row.to_le_bytes());
    mix(&[
        u8::from(c.visible),
        u8::from(screen.cursor_in_viewport()),
        u8::from(screen.mouse_input()),
    ]);
    mix(&(screen.top() as u64).to_le_bytes());
    mix(&(screen.first() as u64).to_le_bytes());
    mix(&screen.history_epoch().to_le_bytes());
    h
}

fn fnv1a_pair(a: u64, b: u64) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &byte in a.to_le_bytes().iter().chain(b.to_le_bytes().iter()) {
        h ^= u64::from(byte);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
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

fn run_batch(
    case: &str,
    cols: u16,
    rows: u16,
    initial: Option<&[u8]>,
    steps: &[Vec<u8>],
    warmups: usize,
    runs: usize,
) {
    assert!(
        steps.len() >= 2 && steps.len().is_multiple_of(2),
        "recycled 2-slot verification requires an even number of steps >= 2"
    );
    let mut term = Terminal::new(cols, rows, 1000).unwrap();
    let mut oracle = Terminal::new(cols, rows, 1000).unwrap();
    let mut spare = [Screen::default(), Screen::default()];
    let mut oracle_screen = Screen::default();
    if let Some(fill) = initial {
        term.write(fill);
        oracle.write(fill);
        term.read_screen(&mut spare[0]).unwrap();
        term.read_screen(&mut spare[1]).unwrap();
        oracle.read_screen(&mut oracle_screen).unwrap();
        assert_eq!(spare[1], oracle_screen);
    }

    let mut samples = Vec::with_capacity(runs);
    let mut combined_hash = 0u64;
    for iter in 0..(warmups + runs) {
        // Timed section runs only prebuilt `term.write` + `term.read_screen`
        // (no command-string formatting and no oracle writes).
        let t0 = Instant::now();
        for (step, seq) in steps.iter().enumerate() {
            term.write(seq);
            term.read_screen(&mut spare[step % 2]).unwrap();
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0;

        // Verify both recycled slots (penultimate step in slot 0, final step in slot 1)
        // against the independent oracle outside timing.
        let last = steps.len() - 1;
        for seq in &steps[..last] {
            oracle.write(seq);
        }
        oracle.read_screen(&mut oracle_screen).unwrap();
        assert_eq!(spare[0], oracle_screen, "{case}: slot 0 parity mismatch");
        let hash_0 = fnv1a_screen(&spare[0]);
        oracle.write(&steps[last]);
        oracle.read_screen(&mut oracle_screen).unwrap();
        assert_eq!(spare[1], oracle_screen, "{case}: slot 1 parity mismatch");
        let hash_1 = fnv1a_screen(&spare[1]);
        combined_hash = fnv1a_pair(hash_0, hash_1);

        if iter >= warmups {
            samples.push(ms);
        }
    }
    emit(
        case,
        warmups,
        &samples,
        &format!(
            "\"cols\":{cols},\"rows\":{rows},\"reads_per_run\":{},\"timed_op\":\"write_and_read_screen\",\"screen_fnv1a\":\"{combined_hash:016x}\"",
            steps.len()
        ),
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
                    "\x1b[{};1H\x1b[1;32mRow {r:02}\x1b[0m: \x1b[4;38;5;208mdeterministic\x1b[0m grid content ",
                    r + 1
                )
                .as_bytes(),
            );
            for c in 0..(cols.saturating_sub(38)) {
                fill.push(b'a' + (c % 26) as u8);
            }
        }

        // Case A: Single-character echo (1 dirty row, 200 steps).
        let partial_char_steps: Vec<Vec<u8>> = (0..200usize)
            .map(|step| {
                format!(
                    "\x1b[{};{}H\x1b[38;5;{}m{}\x1b[0m",
                    rows,
                    (step % usize::from(cols)) + 1,
                    16 + (step % 216),
                    (b'A' + (step % 26) as u8) as char
                )
                .into_bytes()
            })
            .collect();
        run_batch(
            &format!("perf_r2_load4_read_screen/partial_char_{cols}x{rows}"),
            cols,
            rows,
            Some(&fill),
            &partial_char_steps,
            warmups,
            runs,
        );

        // Case B: Cursor-only moves (0 cell edits, 200 steps).
        let cursor_only_steps: Vec<Vec<u8>> = (0..200usize)
            .map(|step| {
                format!(
                    "\x1b[{};{}H",
                    (step % usize::from(rows)) + 1,
                    ((step * 7) % usize::from(cols)) + 1
                )
                .into_bytes()
            })
            .collect();
        run_batch(
            &format!("perf_r2_load4_read_screen/cursor_only_{cols}x{rows}"),
            cols,
            rows,
            Some(&fill),
            &cursor_only_steps,
            warmups,
            runs,
        );

        // Case C: Full single-row rewrite (1 full SGR row dirty, 200 steps).
        let full_row_steps: Vec<Vec<u8>> = (0..200usize)
            .map(|step| {
                let row_1 = (step % usize::from(rows)) + 1;
                let mut line = format!(
                    "\x1b[{row_1};1H\x1b[1;38;2;{};{};{}mStep {step:03} ",
                    (step * 5) % 256,
                    (step * 11) % 256,
                    (step * 17) % 256
                )
                .into_bytes();
                let prefix_cols = 9usize;
                for c in 0..(usize::from(cols).saturating_sub(prefix_cols)) {
                    line.push(b'a' + ((c + step) % 26) as u8);
                }
                line.extend_from_slice(b"\x1b[0m");
                line
            })
            .collect();
        run_batch(
            &format!("perf_r2_load4_read_screen/full_row_edit_{cols}x{rows}"),
            cols,
            rows,
            Some(&fill),
            &full_row_steps,
            warmups,
            runs,
        );

        // Case D: Full-screen redraw (all rows dirty, 40 steps).
        let full_redraw_steps: Vec<Vec<u8>> = (0..40usize)
            .map(|step| {
                let mut buf = Vec::with_capacity(fill.len() + 24);
                buf.extend_from_slice(&fill);
                buf.extend_from_slice(format!("\x1b[1;1H{:04}", step).as_bytes());
                buf
            })
            .collect();
        run_batch(
            &format!("perf_r2_load4_read_screen/full_redraw_{cols}x{rows}"),
            cols,
            rows,
            None,
            &full_redraw_steps,
            warmups,
            runs,
        );
    }
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_load4_encode_input() {
    use crate::input::{Input, KeyPress, encode_key_fresh_oracle};

    let presses: Vec<KeyPress> = vec![
        KeyPress {
            key: "a".into(),
            text: Some("a".into()),
            ..Default::default()
        },
        KeyPress {
            key: "enter".into(),
            ..Default::default()
        },
        KeyPress {
            key: "a".into(),
            text: Some("A".into()),
            shift: true,
            ..Default::default()
        },
        KeyPress {
            key: "up".into(),
            ..Default::default()
        },
        KeyPress {
            key: "c".into(),
            control: true,
            ..Default::default()
        },
        KeyPress {
            key: "x".into(),
            alt: true,
            ..Default::default()
        },
        KeyPress {
            key: "backspace".into(),
            ..Default::default()
        },
        KeyPress {
            key: "space".into(),
            text: Some(" ".into()),
            ..Default::default()
        },
    ];
    let inputs: Vec<Input> = presses.iter().cloned().map(Input::Key).collect();

    const KEYSTROKES: usize = 10_000;
    let warmups = 2;
    let runs = 10;

    for (label, setup) in [("legacy_10k", &b""[..]), ("kitty_10k", b"\x1b[>5u")] {
        let mut terminal = Terminal::new(80, 24, 0).unwrap();
        if !setup.is_empty() {
            terminal.write(setup);
        }
        let mut fresh_samples = Vec::with_capacity(runs);
        let mut reused_samples = Vec::with_capacity(runs);
        let mut fresh_hash = None;
        let mut reused_hash = None;
        // Interleave fresh (A) and reused (B) in AB/BA pairs each iteration.
        for iter in 0..(warmups + runs) {
            let order = if iter % 2 == 0 {
                [false, true]
            } else {
                [true, false]
            };
            for reused in order {
                let t0 = Instant::now();
                let mut h = 0xcbf2_9ce4_8422_2325u64;
                for step in 0..KEYSTROKES {
                    let idx = step % presses.len();
                    let bytes = if reused {
                        terminal.encode_input(&inputs[idx]).unwrap()
                    } else {
                        encode_key_fresh_oracle(&terminal, &presses[idx])
                    };
                    for &b in &bytes {
                        h ^= u64::from(b);
                        h = h.wrapping_mul(0x0000_0100_0000_01b3);
                    }
                }
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                if reused {
                    if let Some(prev) = reused_hash {
                        assert_eq!(prev, h);
                    } else {
                        reused_hash = Some(h);
                    }
                    if iter >= warmups {
                        reused_samples.push(ms);
                    }
                } else {
                    if let Some(prev) = fresh_hash {
                        assert_eq!(prev, h);
                    } else {
                        fresh_hash = Some(h);
                    }
                    if iter >= warmups {
                        fresh_samples.push(ms);
                    }
                }
            }
        }
        assert_eq!(
            reused_hash, fresh_hash,
            "reused encoder hash diverged from fresh oracle on {label}"
        );
        emit(
            &format!("perf_r2_load4_encode_input/fresh_{label}"),
            warmups,
            &fresh_samples,
            &format!(
                "\"keystrokes\":{KEYSTROKES},\"encoded_fnv1a\":\"{:016x}\"",
                fresh_hash.unwrap()
            ),
        );
        emit(
            &format!("perf_r2_load4_encode_input/reused_{label}"),
            warmups,
            &reused_samples,
            &format!(
                "\"keystrokes\":{KEYSTROKES},\"encoded_fnv1a\":\"{:016x}\"",
                reused_hash.unwrap()
            ),
        );
    }
}

/// Taking the rows above the screen out of one engine and writing them into
/// the next, as after lost output. Each run hands its rows to the next one.
#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_carried_history() {
    const COLS: u16 = 120;
    const ROWS: u16 = 40;
    let warmups = 2;
    let runs = 10;

    // A line as an agent prints it: a few colours, almost half of it empty.
    let agent = |row: usize| {
        format!(
            "\x1b[38;5;{}m●\x1b[0m \x1b[1mUpdate\x1b[0m(src/module_{row:05}.rs) \x1b[2mline {row:05}\x1b[0m \x1b[32m+ let value = compute(row);\x1b[0m\r\n",
            16 + row % 216
        )
    };
    // Every column written, in another of 24 direct colours every six.
    let full = |row: usize| {
        let mut line = String::new();
        for word in 0..usize::from(COLS) / 6 {
            let colour = (row + word) % 24;
            line.push_str(&format!(
                "\x1b[38;2;{};{};200m{:05} ",
                100 + colour,
                250 - colour,
                (row * 20 + word) % 100_000
            ));
        }
        line.push_str("\x1b[0m\r\n");
        line
    };
    let make = |lines: usize, line: &dyn Fn(usize) -> String| {
        let mut terminal = Terminal::for_stream(COLS, ROWS).unwrap();
        for row in 0..lines + usize::from(ROWS) - 1 {
            terminal.write_stream(line(row).as_bytes());
        }
        terminal
    };

    for (case, lines, mut terminal) in [
        ("agent_10k", Some(10_000), make(10_000, &agent)),
        ("full_width_10k", Some(10_000), make(10_000, &full)),
        // As many as a terminal of this width has room for.
        ("agent_all_it_holds", None, make(60_000, &agent)),
    ] {
        let mut take = Vec::with_capacity(runs);
        let mut write = Vec::with_capacity(runs);
        let mut bytes = 0;
        for iter in 0..(warmups + runs) {
            let held = terminal.history().unwrap();
            if let Some(lines) = lines {
                assert_eq!(held, lines, "{case}: rows lost before run {iter}");
            }
            let mut next = Terminal::for_stream(COLS, ROWS).unwrap();
            let t0 = Instant::now();
            let history = terminal.into_history().unwrap();
            let taken = t0.elapsed().as_secs_f64() * 1000.0;
            let t0 = Instant::now();
            next.write_history(&history).unwrap();
            let written = t0.elapsed().as_secs_f64() * 1000.0;
            bytes = history.output.len();
            terminal = next;
            if iter >= warmups {
                take.push(taken);
                write.push(written);
            }
        }
        let extra = format!(
            "\"cols\":{COLS},\"rows\":{ROWS},\"history\":{},\"output_bytes\":{bytes}",
            terminal.history().unwrap()
        );
        for (step, samples) in [("take", &take), ("write", &write)] {
            emit(
                &format!("perf_r2_carried_history/{step}_{case}"),
                warmups,
                samples,
                &extra,
            );
        }
    }
}
