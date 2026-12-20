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

    let cancel = local::Cancel::new();
    let hello_seen = Arc::new(AtomicUsize::new(0));
    let mut clients = Vec::with_capacity(20);
    for id in 0..20usize {
        let path = sse_sock.to_str().unwrap().to_owned();
        let target = format!("/api/stream?id={id:02}");
        let expected_needle = format!(r#"data: {{"target":"{target}"}}"#);
        let cancel_worker = cancel.clone();
        let hellos = Arc::clone(&hello_seen);
        clients.push(thread::spawn(move || -> String {
            let mut got_hello = false;
            let mut buf = String::new();
            let res = local::stream_with_cancel(
                &path,
                &target,
                Some("5e7e55000438"),
                None,
                Duration::from_secs(30),
                &cancel_worker,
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
    // Let every stream park on its next read, so cancellation wakes idle readers.
    thread::sleep(Duration::from_secs(1));
    let cancel_t0 = Instant::now();
    cancel.stop();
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
            let crate::views::DocumentBody::Memory(html) = &rev.html else {
                panic!("legacy bench body in memory");
            };
            assert_eq!(html.len(), size);
            if iter == 0 {
                returned_sha = sha256_hex(html.as_bytes());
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

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_roster_decode_and_poll() {
    use std::collections::BTreeMap;
    use std::hint::black_box;

    // Part 1: Snapshot::update decoding 50, 200, 500 agents (/api/agents).
    for n in [50usize, 200, 500] {
        let items: Vec<serde_json::Value> = (0..n)
            .map(|i| {
                let state = match i % 3 {
                    0 => "idle",
                    1 => "busy",
                    _ => "waiting_for_human",
                };
                json!({
                    "name": format!("agent-{i:04}"),
                    "configured": true,
                    "state": state,
                    "registration_id": format!("{i:032x}"),
                    "machine": { "id": "5f2c9e0d1b7a4e38", "name": "laptop" },
                    "online": true,
                    "runtime": "codex",
                    "mode": "sandboxed",
                    "live_mode": "sandboxed",
                    "mode_pending_until_restart": false,
                    "model": "gpt-5",
                    "model_source": "runtime",
                    "reason": if state == "waiting_for_human" { Some("approval") } else { None },
                    "state_source": "push",
                    "evidence": ["heartbeat ok"],
                    "current_issue": i + 1,
                    "state_since": 1_700_000_000.0 + i as f64,
                    "waiting": null,
                    "background": { "running": 1, "queued": 0, "processes": 2 },
                    "dir": format!("/work/repo-{:02}", i % 10),
                    "held_queue": null,
                    "queued": 0,
                    "restart": null,
                    "browser": null,
                })
            })
            .collect();
        let payload = serde_json::to_vec(&json!({ "items": items })).unwrap();
        let warmups = 3;
        let runs = 15;
        let iters_per_run = 10;
        let mut samples = Vec::with_capacity(runs);
        let mut snapshot = crate::Snapshot::default();
        for iter in 0..(warmups + runs) {
            let t0 = Instant::now();
            for _ in 0..iters_per_run {
                snapshot.update(&payload);
                black_box(&snapshot.states);
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(snapshot.states.len(), n);
            assert_eq!(snapshot.details.len(), n);
            assert!(snapshot.error.is_none());
            if iter >= warmups {
                samples.push(ms);
            }
        }
        emit_report(
            &format!("perf_r2_roster_decode_and_poll/snapshot_update_{n}_agents"),
            warmups,
            &samples,
            json!({
                "agents": n,
                "payload_bytes": payload.len(),
                "iters_per_run": iters_per_run,
            }),
        );
    }

    // Part 2: reports::read_knowing on an unchanged 500-item ReportPage (100 ticks).
    let answer_text = "a".repeat(512);
    let items: Vec<crate::views::ReportItem> = (1..=500u64)
        .rev()
        .map(|id| crate::views::ReportItem {
            id,
            author: format!("agent-{:02}", id % 20),
            author_id: Some(format!("{id:032x}")),
            registered: true,
            created_at: "2026-12-04T09:00:00Z".into(),
            conversation_id: Some(id.to_string()),
            content: crate::views::ReportContent::Response {
                question: format!("Status update for task {id}?"),
                answer: answer_text.clone(),
                action: "Review next step".into(),
                superseded_by: None,
                blocks: Vec::new(),
                part_of: None,
                began: Some("2026-12-04T09:00:00Z".into()),
            },
        })
        .collect();
    let agents: Vec<String> = (0..20).map(|i| format!("agent-{i:02}")).collect();
    let runtimes: BTreeMap<String, String> = agents
        .iter()
        .map(|name| (name.clone(), "codex".into()))
        .collect();
    let known = crate::views::content::Data::Reports(crate::views::ReportPage {
        items,
        next: None,
        agents,
        runtimes,
    });

    let head_body = serde_json::to_vec(&json!({
        "items": [{
            "id": 500,
            "author_name": "agent-00",
            "agent_name": "agent-00",
            "author_id": format!("{:032x}", 500u64),
            "created_at": "2026-12-04T09:00:00Z",
            "conversation_id": 500,
            "response": {
                "question": "Status update for task 500?",
                "answer": answer_text,
                "action": "Review next step",
            },
            "superseded_by": null,
        }],
        "has_more": false,
        "next_before_id": null,
    }))
    .unwrap();
    let mut head_reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        head_body.len()
    )
    .into_bytes();
    head_reply.extend_from_slice(&head_body);

    let (_dir, conn, listener) = crate::transport::tests::served_connection();
    listener.set_nonblocking(false).unwrap();
    let sock_path = listener
        .local_addr()
        .unwrap()
        .as_pathname()
        .unwrap()
        .to_path_buf();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let served = Arc::new(AtomicUsize::new(0));
    let served_srv = Arc::clone(&served);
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
            let _ = stream.write_all(&head_reply);
            let _ = stream.flush();
            served_srv.fetch_add(1, Ordering::Relaxed);
        }
    });

    let request = crate::views::Request::Reports(crate::views::ReportQuery::Responses(None), None);
    let warmups = 1;
    let runs = 5;
    let ticks_per_run = 100;
    let mut samples = Vec::with_capacity(runs);
    for iter in 0..(warmups + runs) {
        let t0 = Instant::now();
        for _ in 0..ticks_per_run {
            let read = crate::views::content::read_knowing(
                &conn,
                &request,
                Some(&known),
                None,
                &|| true,
            );
            let Ok(crate::views::content::Data::Reports(page)) = read.result else {
                panic!("unexpected read_knowing result: {:?}", read.result);
            };
            assert_eq!(page.items.len(), 500);
            black_box(page);
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        if iter >= warmups {
            samples.push(ms);
        }
    }
    stop.store(true, Ordering::SeqCst);
    let _ = UnixStream::connect(&sock_path);
    srv.join().unwrap();
    let served_total = served.load(Ordering::Relaxed);
    assert_eq!(served_total, (warmups + runs) * ticks_per_run);
    emit_report(
        "perf_r2_roster_decode_and_poll/reports_read_knowing_500_unchanged_100_ticks",
        warmups,
        &samples,
        json!({
            "items": 500,
            "ticks_per_run": ticks_per_run,
            "server_handled": served_total,
        }),
    );
}
