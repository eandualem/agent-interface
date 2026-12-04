//! Load 4 headless `--release` performance benchmark for `capture_limited`:
//! 200 `discovery::read_sessions` calls + cold `connection::connect` to 1, 8,
//! and 32 sessions on a disposable unswept private `TmuxServer`.

use std::{fmt::Write as _, time::Instant};

use agent_interface_test_support::TmuxServer;
use serde_json::json;

use crate::{connection, discovery};

fn fnv1a_bytes(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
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

fn emit(case: &str, warmups: usize, samples_ms: &[f64], mut extra: serde_json::Value) {
    let mut sorted = samples_ms.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let med = percentile(&sorted, 0.50);
    let iqr = percentile(&sorted, 0.75) - percentile(&sorted, 0.25);
    let p95 = percentile(&sorted, 0.95);
    let min = sorted.first().copied().unwrap_or(0.0);
    let max = sorted.last().copied().unwrap_or(0.0);
    if let Some(map) = extra.as_object_mut() {
        map.entry("elapsed_ms")
            .or_insert_with(|| json!((med * 1000.0).round() / 1000.0));
        map.entry("elapsed_us")
            .or_insert_with(|| json!((med * 1_000_000.0).round() / 1000.0));
    }
    println!(
        "\nPERF_R2_JSON {}",
        json!({
            "case": case,
            "warmups": warmups,
            "runs": sorted.len(),
            "median_ms": (med * 1000.0).round() / 1000.0,
            "iqr_ms": (iqr * 1000.0).round() / 1000.0,
            "p95_ms": (p95 * 1000.0).round() / 1000.0,
            "min_ms": (min * 1000.0).round() / 1000.0,
            "max_ms": (max * 1000.0).round() / 1000.0,
            "oracle_sha256": serde_json::Value::Null,
            "metrics": extra,
        })
    );
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_load4_capture_limited() {
    let server = TmuxServer::start_unswept().unwrap();
    for i in 1..32 {
        server
            .run(&[
                "new-session",
                "-d",
                "-s",
                &format!("perf-{i:02}"),
                "-x",
                "80",
                "-y",
                "24",
                "sh",
            ])
            .unwrap();
    }
    let socket = server.socket().unwrap();

    // 1. 200 sequential `discovery::read_sessions` calls.
    for _ in 0..10 {
        let sessions = discovery::read_sessions(&socket).unwrap();
        assert_eq!(sessions.len(), 32);
    }
    let mut per_call_ms = Vec::with_capacity(200);
    let mut sessions_hash = 0u64;
    let t_all = Instant::now();
    for iter in 0..200 {
        let t0 = Instant::now();
        let mut sessions = discovery::read_sessions(&socket).unwrap();
        per_call_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(sessions.len(), 32);
        if iter == 0 {
            sessions.sort();
            sessions_hash = fnv1a_bytes(sessions.join(",").as_bytes());
        }
    }
    let total_ms = t_all.elapsed().as_secs_f64() * 1000.0;
    emit(
        "perf_r2_load4_capture_limited/read_sessions_200",
        10,
        &per_call_ms,
        json!({
            "calls": 200,
            "sessions": 32,
            "total_ms": (total_ms * 1000.0).round() / 1000.0,
            "sessions_fnv1a": format!("{sessions_hash:016x}"),
        }),
    );

    // 2. Cold `connection::connect` to 1, 8, and 32 sessions.
    for count in [1usize, 8, 32] {
        let mut samples = Vec::with_capacity(3);
        let mut layout_hash = 0u64;
        for iter in 0..4 {
            let t0 = Instant::now();
            let mut connected = Vec::with_capacity(count);
            for i in 0..count {
                let name = if i == 0 {
                    TmuxServer::SESSION.to_owned()
                } else {
                    format!("perf-{i:02}")
                };
                let conn = connection::connect(&socket, &name).unwrap();
                connected.push(conn);
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            if iter == 0 {
                let mut desc = String::new();
                for c in &connected {
                    let _ = write!(desc, "w{}(", c.layout.window);
                    for p in &c.layout.panes {
                        let _ = write!(
                            desc,
                            "%{}:{},{}@{}x{};",
                            p.id.0, p.left, p.top, p.cols, p.rows
                        );
                    }
                    desc.push(')');
                }
                layout_hash = fnv1a_bytes(desc.as_bytes());
            }
            for mut conn in connected {
                let _ = conn.client.kill();
                let _ = conn.client.wait();
            }
            if iter >= 1 {
                samples.push(ms);
            }
        }
        emit(
            &format!("perf_r2_load4_capture_limited/cold_attach_{count}"),
            1,
            &samples,
            json!({
                "sessions": count,
                "layout_fnv1a": format!("{layout_hash:016x}"),
            }),
        );
    }
}
