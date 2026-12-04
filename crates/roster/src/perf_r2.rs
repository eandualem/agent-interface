//! Headless `--release` performance benchmarks for `agent-interface-roster`:
//! - `perf_r2_load1_uds_transport`: 1,000 sequential small verified UDS GETs +
//!   20 quiet SSE streams held idle then cancelled cleanly.
//! - `perf_r2_load2_doc_decode`: `views::documents::decode` on 4/16/32 MiB docs.

use std::{
    fmt::Write as _,
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use agent_interface_test_support::unix_http;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::transport::local;

fn sha256_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(64);
    for b in Sha256::digest(bytes) {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn emit_report(case: &str, warmups: usize, samples_ms: &[f64], mut extra: serde_json::Value) {
    let mut sorted = samples_ms.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let median = percentile(&sorted, 0.50);
    let p25 = percentile(&sorted, 0.25);
    let p75 = percentile(&sorted, 0.75);
    let p95 = percentile(&sorted, 0.95);
    let min = sorted.first().copied().unwrap_or(0.0);
    let max = sorted.last().copied().unwrap_or(0.0);
    let oracle_sha256 = extra
        .as_object()
        .and_then(|map| map.get("sha256").cloned())
        .unwrap_or(serde_json::Value::Null);
    if let Some(map) = extra.as_object_mut() {
        map.entry("elapsed_ms")
            .or_insert_with(|| json!((median * 1000.0).round() / 1000.0));
        map.entry("elapsed_us")
            .or_insert_with(|| json!((median * 1_000_000.0).round() / 1000.0));
    }
    println!(
        "\nPERF_R2_JSON {}",
        json!({
            "case": case,
            "warmups": warmups,
            "runs": sorted.len(),
            "median_ms": (median * 1000.0).round() / 1000.0,
            "iqr_ms": ((p75 - p25) * 1000.0).round() / 1000.0,
            "p95_ms": (p95 * 1000.0).round() / 1000.0,
            "min_ms": (min * 1000.0).round() / 1000.0,
            "max_ms": (max * 1000.0).round() / 1000.0,
            "oracle_sha256": oracle_sha256,
            "metrics": extra,
        })
    );
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_load1_uds_transport() {
    // Part 1: 1,000 sequential small verified UDS GETs.
    let dir = tempfile::tempdir().unwrap();
    let (sock, listener) = unix_http::bind_private(dir.path(), "uds.sock").unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let handled = Arc::new(AtomicUsize::new(0));
    let handled_srv = Arc::clone(&handled);
    let reply_body = br#"{"items":[{"name":"a","state":"idle"}]}"#;
    let reply_bytes = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        reply_body.len()
    )
    .into_bytes();
    let mut full_reply = reply_bytes;
    full_reply.extend_from_slice(reply_body);

    let srv = thread::spawn(move || {
        let _ = listener.set_nonblocking(true);
        while !stop_srv.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let Ok(clone) = stream.try_clone() else {
                        continue;
                    };
                    let mut reader = BufReader::new(clone);
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 0 {
                        if line == "\r\n" || line == "\n" {
                            break;
                        }
                        line.clear();
                    }
                    let _ = stream.write_all(&full_reply);
                    let _ = stream.flush();
                    handled_srv.fetch_add(1, Ordering::Relaxed);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_micros(200));
                }
                Err(_) => break,
            }
        }
    });

    let sock_str = sock.to_str().unwrap().to_owned();
    // Warmup 50 requests.
    for _ in 0..50 {
        let r = local::profile_response(
            &sock_str,
            "/api/agents",
            "5e7e55000438",
            None,
            1024 * 1024,
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(r.status, 200);
    }

    let rounds = 5;
    let per_round = 200; // 5 * 200 = 1,000 timed sequential GETs
    let mut round_samples = Vec::with_capacity(rounds);
    let mut last_sha = String::new();
    for _ in 0..rounds {
        let t0 = Instant::now();
        for _ in 0..per_round {
            let r = local::profile_response(
                &sock_str,
                "/api/agents",
                "5e7e55000438",
                None,
                1024 * 1024,
                Duration::from_secs(5),
            )
            .unwrap();
            assert_eq!(r.status, 200);
            if last_sha.is_empty() {
                last_sha = sha256_hex(&r.body);
            }
        }
        round_samples.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    stop.store(true, Ordering::Relaxed);
    let _ = UnixStream::connect(&sock);
    let _ = srv.join();
    emit_report(
        "perf_r2_load1_uds_transport/sequential_gets_1000",
        50,
        &round_samples,
        json!({
            "requests_per_round": per_round,
            "total_timed_requests": rounds * per_round,
            "server_handled": handled.load(Ordering::Relaxed),
            "sha256": last_sha,
        }),
    );

    // Part 2: 20 quiet SSE streams held for 1 s, then cancelled cleanly.
    let dir2 = tempfile::tempdir().unwrap();
    let (sse_sock, sse_listener) = unix_http::bind_private(dir2.path(), "sse.sock").unwrap();
    let sse_stop = Arc::new(AtomicBool::new(false));
    let sse_stop_srv = Arc::clone(&sse_stop);
    let sse_srv = thread::spawn(move || {
        let _ = sse_listener.set_nonblocking(true);
        let mut held = Vec::new();
        while !sse_stop_srv.load(Ordering::Relaxed) {
            match sse_listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let Ok(clone) = stream.try_clone() else {
                        continue;
                    };
                    let mut reader = BufReader::new(clone);
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 0 {
                        if line == "\r\n" || line == "\n" {
                            break;
                        }
                        line.clear();
                    }
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: hello\ndata: {}\n\n",
                    );
                    let _ = stream.flush();
                    held.push(stream);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
        drop(held);
    });

    let live = Arc::new(AtomicBool::new(true));
    let live_checks = Arc::new(AtomicUsize::new(0));
    let hello_seen = Arc::new(AtomicUsize::new(0));
    let mut clients = Vec::with_capacity(20);
    for _ in 0..20 {
        let path = sse_sock.to_str().unwrap().to_owned();
        let l = Arc::clone(&live);
        let checks = Arc::clone(&live_checks);
        let hellos = Arc::clone(&hello_seen);
        clients.push(thread::spawn(move || {
            let mut got_hello = false;
            let _ = local::stream(
                &path,
                "/api/stream",
                Some("5e7e55000438"),
                None,
                Duration::from_secs(30),
                &|| {
                    checks.fetch_add(1, Ordering::Relaxed);
                    l.load(Ordering::Relaxed)
                },
                &mut |chunk| {
                    if !got_hello && !chunk.is_empty() {
                        got_hello = true;
                        hellos.fetch_add(1, Ordering::Relaxed);
                    }
                    true
                },
            );
        }));
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while hello_seen.load(Ordering::Relaxed) < 20 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    let checks_before = live_checks.load(Ordering::Relaxed);
    thread::sleep(Duration::from_secs(1));
    let idle_wakeups = live_checks.load(Ordering::Relaxed) - checks_before;
    let cancel_t0 = Instant::now();
    live.store(false, Ordering::Relaxed);
    for c in clients {
        let _ = c.join();
    }
    let cancel_ms = cancel_t0.elapsed().as_secs_f64() * 1000.0;
    sse_stop.store(true, Ordering::Relaxed);
    let _ = UnixStream::connect(&sse_sock);
    let _ = sse_srv.join();
    let sse_sha = sha256_hex(format!("hello:{}", hello_seen.load(Ordering::Relaxed)).as_bytes());
    emit_report(
        "perf_r2_load1_uds_transport/quiet_sse_20_streams",
        0,
        &[cancel_ms],
        json!({
            "streams": 20,
            "hello_seen": hello_seen.load(Ordering::Relaxed),
            "idle_1s_live_checks": idle_wakeups,
            "cancel_to_join_ms": (cancel_ms * 1000.0).round() / 1000.0,
            "sha256": sse_sha,
        }),
    );
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_load2_doc_decode() {
    for size_mib in [4usize, 16, 32] {
        let size = size_mib * 1024 * 1024;
        let html = "x".repeat(size);
        let sha = sha256_hex(html.as_bytes());
        let meta = serde_json::to_vec(&json!({
            "id": 7,
            "document_id": "d0000000000000000000000000000007",
            "author_id": "a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0",
            "author_name": "perf",
            "agent_name": null,
            "title": "Decode bench",
            "created_at": "2026-12-04T09:00:00Z",
            "content_bytes": size,
            "content_sha256": sha,
            "supersedes_id": null,
            "superseded_by": null,
        }))
        .unwrap();
        let mut wire = Vec::with_capacity(meta.len() + size + 32);
        wire.extend_from_slice(&meta[..meta.len() - 1]);
        wire.extend_from_slice(br#","html":"#);
        serde_json::to_writer(&mut wire, &html).unwrap();
        wire.push(b'}');
        drop(html);

        let warmups = 1;
        let runs = 5;
        let mut samples = Vec::with_capacity(runs);
        for iter in 0..(warmups + runs) {
            let t0 = Instant::now();
            let rev = crate::views::decode_for_bench(&wire, 7).unwrap();
            let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(rev.html.len(), size);
            if iter >= warmups {
                samples.push(elapsed);
            }
        }
        emit_report(
            &format!("perf_r2_load2_doc_decode/{size_mib}mib"),
            warmups,
            &samples,
            json!({"doc_bytes": size, "wire_bytes": wire.len(), "sha256": sha}),
        );
    }
}
