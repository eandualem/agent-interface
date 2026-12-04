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
        while let Ok((mut stream, _)) = listener.accept() {
            if stop_srv.load(Ordering::SeqCst) {
                break;
            }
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
        assert_eq!(r.body, reply_body);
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
            assert_eq!(r.body, reply_body);
            if last_sha.is_empty() {
                last_sha = sha256_hex(&r.body);
            }
        }
        round_samples.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    stop.store(true, Ordering::SeqCst);
    let _ = UnixStream::connect(&sock);
    srv.join().unwrap();
    let served_total = handled.load(Ordering::Relaxed);
    assert_eq!(served_total, 50 + rounds * per_round);
    emit_report(
        "perf_r2_load1_uds_transport/sequential_gets_1000",
        50,
        &round_samples,
        json!({
            "requests_per_round": per_round,
            "total_timed_requests": rounds * per_round,
            "server_handled": served_total,
            "sha256": last_sha,
        }),
    );

    // Part 2: 20 quiet SSE streams held for 1 s, then cancelled cleanly.
    let dir2 = tempfile::tempdir().unwrap();
    let (sse_sock, sse_listener) = unix_http::bind_private(dir2.path(), "sse.sock").unwrap();
    let sse_stop = Arc::new(AtomicBool::new(false));
    let sse_stop_srv = Arc::clone(&sse_stop);
    let sse_srv = thread::spawn(move || {
        let mut held = Vec::new();
        while let Ok((mut stream, _)) = sse_listener.accept() {
            if sse_stop_srv.load(Ordering::SeqCst) {
                break;
            }
            let Ok(clone) = stream.try_clone() else {
                continue;
            };
            let mut reader = BufReader::new(clone);
            let mut request_line = String::new();
            if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                continue;
            }
            let target = request_line.split_whitespace().nth(1).unwrap_or("");
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                if line == "\r\n" || line == "\n" {
                    break;
                }
                line.clear();
            }
            let body = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: hello\ndata: {{\"target\":\"{target}\"}}\n\n"
            );
            let _ = stream.write_all(body.as_bytes());
            let _ = stream.flush();
            held.push(stream);
        }
        drop(held);
    });

    let live = Arc::new(AtomicBool::new(true));
    let live_checks = Arc::new(AtomicUsize::new(0));
    let hello_seen = Arc::new(AtomicUsize::new(0));
    let mut clients = Vec::with_capacity(20);
    for id in 0..20usize {
        let path = sse_sock.to_str().unwrap().to_owned();
        let target = format!("/api/stream?id={id:02}");
        let expected_needle = format!(r#"data: {{"target":"{target}"}}"#);
        let l = Arc::clone(&live);
        let checks = Arc::clone(&live_checks);
        let hellos = Arc::clone(&hello_seen);
        clients.push(thread::spawn(move || -> String {
            let mut got_hello = false;
            let mut buf = String::new();
            let res = local::stream(
                &path,
                &target,
                Some("5e7e55000438"),
                None,
                Duration::from_secs(30),
                &|| {
                    checks.fetch_add(1, Ordering::Relaxed);
                    l.load(Ordering::Relaxed)
                },
                &mut |chunk| {
                    if !got_hello {
                        buf.push_str(&String::from_utf8_lossy(chunk));
                        if buf.contains("event: hello") && buf.contains(&expected_needle) {
                            got_hello = true;
                            hellos.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    true
                },
            );
            assert!(
                got_hello,
                "stream {id} did not receive expected hello payload: {buf:?}"
            );
            assert!(
                res.is_ok(),
                "stream {id} exited with unexpected error on cancellation: {res:?}"
            );
            expected_needle
        }));
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while hello_seen.load(Ordering::Relaxed) < 20 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        hello_seen.load(Ordering::Relaxed),
        20,
        "all 20 quiet SSE streams must reach ready hello state"
    );
    let checks_before = live_checks.load(Ordering::Relaxed);
    thread::sleep(Duration::from_secs(1));
    let idle_wakeups = live_checks.load(Ordering::Relaxed) - checks_before;
    let cancel_t0 = Instant::now();
    live.store(false, Ordering::Relaxed);
    let mut payloads = Vec::with_capacity(20);
    for c in clients {
        payloads.push(c.join().expect("SSE client thread panicked"));
    }
    let cancel_ms = cancel_t0.elapsed().as_secs_f64() * 1000.0;
    sse_stop.store(true, Ordering::SeqCst);
    let _ = UnixStream::connect(&sse_sock);
    sse_srv.join().unwrap();
    payloads.sort();
    let sse_sha = sha256_hex(payloads.join("\n").as_bytes());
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
        let doc_id = "d0000000000000000000000000000007";
        let html = "x".repeat(size);
        let expected_sha = sha256_hex(html.as_bytes());
        let meta = serde_json::to_vec(&json!({
            "id": 7,
            "document_id": doc_id,
            "author_id": "a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0",
            "author_name": "perf",
            "agent_name": null,
            "title": "Decode bench",
            "created_at": "2026-12-04T09:00:00Z",
            "content_bytes": size,
            "content_sha256": expected_sha,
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
        let mut returned_sha = String::new();
        for iter in 0..(warmups + runs) {
            let t0 = Instant::now();
            let rev = crate::views::decode_for_bench(&wire, 7).unwrap();
            let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(rev.metadata.id, 7);
            assert_eq!(rev.metadata.document_id, doc_id);
            assert_eq!(rev.metadata.title, "Decode bench");
            assert_eq!(rev.metadata.content_bytes, size);
            assert_eq!(rev.metadata.content_sha256, expected_sha);
            assert_eq!(rev.html.len(), size);
            if iter == 0 {
                returned_sha = sha256_hex(rev.html.as_bytes());
                assert_eq!(returned_sha, expected_sha);
            }
            if iter >= warmups {
                samples.push(elapsed);
            }
        }
        emit_report(
            &format!("perf_r2_load2_doc_decode/{size_mib}mib"),
            warmups,
            &samples,
            json!({"doc_bytes": size, "wire_bytes": wire.len(), "sha256": returned_sha}),
        );
    }
}
