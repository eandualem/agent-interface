//! Shared test-only helpers for headless `--release` performance benchmarks.
//!
//! All benchmarks print one structured JSON line per scenario containing warmup
//! and run counts, median/IQR/p95 timings, counts and SHA-256 correctness
//! digests so baseline and candidate builds can be compared strictly.

use std::{
    fmt::Write as _,
    io::{BufRead, BufReader, Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use agent_interface_roster::profiles::{Connection, Profile};
use agent_interface_test_support::unix_http;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Hex-encoded SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Compute percentile (`p` in `0.0..=1.0`) from a sorted slice using linear interpolation.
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

/// Emit a single standalone `PERF_R2_JSON {...}` summary line to stdout.
pub fn emit_report(case: &str, warmups: usize, samples_ms: &[f64], mut extra: Value) {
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
        .and_then(|map| {
            map.get("oracle_sha256")
                .or_else(|| map.get("sha256"))
                .or_else(|| map.get("screen_sha256"))
                .cloned()
        })
        .unwrap_or(Value::Null);
    if let Some(map) = extra.as_object_mut() {
        map.entry("elapsed_ms")
            .or_insert_with(|| json!((median * 1000.0).round() / 1000.0));
        map.entry("elapsed_us")
            .or_insert_with(|| json!((median * 1_000_000.0).round() / 1000.0));
    }
    let record = json!({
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
    });
    println!("\nPERF_R2_JSON {record}");
}

/// Sample the current process RSS in bytes without `unsafe` code.
pub fn current_rss_bytes() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                let kib: u64 = rest.split_whitespace().next()?.parse().ok()?;
                return Some(kib * 1024);
            }
        }
        None
    }
    #[cfg(not(target_os = "linux"))]
    {
        let pid = std::process::id().to_string();
        let output = std::process::Command::new("/bin/ps")
            .args(["-o", "rss=", "-p", &pid])
            .output()
            .ok()?;
        let text = std::str::from_utf8(&output.stdout).ok()?;
        let kib: u64 = text.trim().parse().ok()?;
        Some(kib * 1024)
    }
}

/// Sample macOS physical footprint in bytes via `vmmap -summary` (best effort).
pub fn current_phys_footprint_bytes() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        let pid = std::process::id().to_string();
        let output = std::process::Command::new("/usr/bin/vmmap")
            .args(["-summary", &pid])
            .output()
            .ok()?;
        let text = std::str::from_utf8(&output.stdout).ok()?;
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("Physical footprint:") {
                let token = rest.split_whitespace().next()?;
                return parse_size_token(token);
            }
        }
        None
    }
    #[cfg(not(target_os = "macos"))]
    {
        current_rss_bytes()
    }
}

#[cfg(target_os = "macos")]
fn parse_size_token(token: &str) -> Option<u64> {
    let (num, scale) = if let Some(v) = token.strip_suffix('G') {
        (v, 1024.0 * 1024.0 * 1024.0)
    } else if let Some(v) = token.strip_suffix('M') {
        (v, 1024.0 * 1024.0)
    } else if let Some(v) = token.strip_suffix('K') {
        (v, 1024.0)
    } else if let Some(v) = token.strip_suffix('B') {
        (v, 1.0)
    } else {
        (token, 1.0)
    };
    let value: f64 = num.parse().ok()?;
    Some((value * scale) as u64)
}

/// A simple deterministic xorshift64 RNG for benchmark corpora.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        let mut x = self.0.max(1);
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

/// Generate a deterministic HTML document of exact `bytes` length.
///
/// - `plain_images`: wraps fake base64 `<img>` tags in `<div>` (no `<figure>`).
/// - `ordinary_figures`: wraps images in `<figure>` (triggers `<figure` precheck).
/// - `json_blocks`: embeds `count` blocks of ~`block_bytes` tagged JSON.
pub fn synth_document_html(
    seed: u64,
    bytes: usize,
    ordinary_figures: bool,
    json_blocks: usize,
    json_block_bytes: usize,
) -> String {
    let mut html = String::with_capacity(bytes);
    let _ = write!(
        html,
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Doc {seed}</title></head><body><main>"
    );
    let tail = "</main></body></html>";
    let mut rng = Rng(seed);
    for idx in 0..json_blocks {
        let budget = bytes.saturating_sub(tail.len() + html.len());
        let block = synth_json_block(&mut rng, idx, json_block_bytes.min(budget));
        if block.is_empty() {
            break;
        }
        html.push_str(&block);
    }
    let mut sec = 0usize;
    let filler_b64 = "AAAA".repeat(256);
    while html.len() + tail.len() + 256 < bytes {
        if ordinary_figures && sec.is_multiple_of(8) {
            let chunk = format!(
                "<figure><img src=\"data:image/png;base64,{filler_b64}\" alt=\"fig {sec}\"><figcaption>Figure {sec}</figcaption></figure>\n"
            );
            if html.len() + chunk.len() + tail.len() <= bytes {
                html.push_str(&chunk);
            } else {
                break;
            }
        } else if !ordinary_figures && sec.is_multiple_of(8) {
            let chunk = format!(
                "<div><img src=\"data:image/png;base64,{filler_b64}\" alt=\"img {sec}\"><p>Image {sec}</p></div>\n"
            );
            if html.len() + chunk.len() + tail.len() <= bytes {
                html.push_str(&chunk);
            } else {
                break;
            }
        } else {
            let row = format!(
                "<tr><td>{sec}</td><td>item-{}</td><td>status-ok</td><td>{}</td></tr>\n",
                rng.next() % 100_000,
                rng.next() % 999_999
            );
            if html.len() + row.len() + tail.len() <= bytes {
                html.push_str(&row);
            } else {
                break;
            }
        }
        sec += 1;
    }
    let pad = bytes.saturating_sub(html.len() + tail.len());
    html.extend(std::iter::repeat_n(' ', pad));
    html.push_str(tail);
    debug_assert_eq!(html.len(), bytes);
    html
}

/// Generate one deterministic valid `<pre data-backbone-json="1">` block whose
/// entries carry ~2 KiB scalar payloads alongside duplicate keys, escapes,
/// nested containers and large numbers so four 512 KiB blocks fit comfortably
/// within the shared 8 MiB `code_figures::json::VIEW_LIMIT` budget.
pub fn synth_json_block(rng: &mut Rng, index: usize, target_bytes: usize) -> String {
    let head = format!(
        "<pre data-backbone-json=\"1\">{{\"block\":{index},\"dup\":1,\"dup\":2,\
         \"esc\":\"a\\nb\\\"c\\\"\\u003c&amp;\\u003e\\\\d\",\
         \"big\":90071992547409931234567890,\"items\":["
    );
    let foot = "]}</pre>\n";
    if head.len() + foot.len() > target_bytes {
        return String::new();
    }
    let filler = "payload_segment_0123456789abcdef_".repeat(60);
    let mut out = String::with_capacity(target_bytes);
    out.push_str(&head);
    let mut i = 0usize;
    loop {
        let n = rng.next();
        let entry = format!(
            "{}{{\"id\":{i},\"dup\":\"x\",\"dup\":\"y\",\"ok\":{},\"val\":{},\
             \"nested\":{{\"k\":\"v_{}\",\"arr\":[{},{},null,\"t\\t{}\"]}},\
             \"text\":\"item_{i}_{filler}\"}}",
            if i > 0 { "," } else { "" },
            if n.is_multiple_of(2) { "true" } else { "false" },
            n % 1_000_000,
            n % 9999,
            i,
            n % 500,
            i % 97
        );
        if out.len() + entry.len() + foot.len() > target_bytes {
            break;
        }
        out.push_str(&entry);
        i += 1;
    }
    out.push_str(foot);
    out
}

/// Generate a dense small-object `<pre data-backbone-json="1">` block where
/// many small entries expand heavily and exercise the shared 8 MiB HTML budget.
pub fn synth_dense_json_block(rng: &mut Rng, index: usize, target_bytes: usize) -> String {
    let head = format!(
        "<pre data-backbone-json=\"1\">{{\"block\":{index},\"dup\":1,\"dup\":2,\
         \"esc\":\"a\\nb\\\"c\\\"\\u003c&amp;\\u003e\\\\d\",\
         \"big\":90071992547409931234567890,\"items\":["
    );
    let foot = "]}</pre>\n";
    if head.len() + foot.len() > target_bytes {
        return String::new();
    }
    let mut out = String::with_capacity(target_bytes);
    out.push_str(&head);
    let mut i = 0usize;
    loop {
        let n = rng.next();
        let entry = format!(
            "{}{{\"id\":{i},\"dup\":\"x\",\"dup\":\"y\",\"ok\":{},\"val\":{},\
             \"nested\":{{\"k\":\"v_{}\",\"arr\":[{},{},null,\"t\\t{}\"]}}}}",
            if i > 0 { "," } else { "" },
            if n.is_multiple_of(2) { "true" } else { "false" },
            n % 1_000_000,
            n % 9999,
            i,
            n % 500,
            i % 97
        );
        if out.len() + entry.len() + foot.len() > target_bytes {
            break;
        }
        out.push_str(&entry);
        i += 1;
    }
    out.push_str(foot);
    out
}

/// Generate a `<pre data-backbone-json="1">` block whose deepest scalar sits at
/// exact nesting depth `depth` (root at depth 0, leaf object at `depth - 1`,
/// leaf scalars at `depth`).
pub fn synth_deep_json_doc(depth: usize) -> String {
    let wrappers = depth.saturating_sub(1);
    let mut html = String::from("<!doctype html><html><body><pre data-backbone-json=\"1\">");
    for d in 0..wrappers {
        if d.is_multiple_of(2) {
            let _ = write!(html, "{{\"d{d}\":");
        } else {
            html.push('[');
        }
    }
    html.push_str("{\"leaf\":90071992547409931234567890,\"dup\":1,\"dup\":2}");
    for d in (0..wrappers).rev() {
        if d.is_multiple_of(2) {
            html.push('}');
        } else {
            html.push(']');
        }
    }
    html.push_str("</pre></body></html>");
    html
}

type RequestHandler = dyn Fn(&str, &str) -> (u16, &'static str, Vec<u8>) + Send + Sync;

/// Minimal private UDS HTTP server that authenticates a real `Connection` and
/// delegates requests to `handler(method, target) -> (status, content_type, body)`.
pub struct PrivateProfileServer {
    pub connection: Connection,
    stop: Arc<AtomicBool>,
    socket_path: std::path::PathBuf,
    handle: Option<JoinHandle<()>>,
}

impl PrivateProfileServer {
    pub fn start(
        dir: &Path,
        handler: impl Fn(&str, &str) -> (u16, &'static str, Vec<u8>) + Send + Sync + 'static,
    ) -> Self {
        let (socket_path, listener) = unix_http::bind_private(dir, "api.sock").unwrap();
        let tmux_path = dir.join("tmux.sock");
        let profile_id = "5e7e55000438";
        let instance_id = "5e7e5500043800000000000000000001";
        let machine_id = "5e7e550004380001";
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let handler = Arc::new(handler);
        let handle = thread::Builder::new()
            .name("perf-r2-uds".into())
            .spawn(move || {
                while let Ok((stream, _)) = listener.accept() {
                    if stop_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    let h = Arc::clone(&handler);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
                    serve_one(stream, profile_id, instance_id, machine_id, &*h);
                }
            })
            .unwrap();

        let show_json = json!({
            "protocol_version": 2,
            "profile_id": profile_id,
            "instance_id": instance_id,
            "machine": {"id": machine_id},
            "state": "serving",
            "display_name": "Perf",
            "home": true,
            "socket": socket_path,
            "tmux_socket": tmux_path,
            "credential_reference": {"type": "socket"},
        });
        let profile = Profile::parse(&serde_json::to_vec(&show_json).unwrap()).unwrap();
        let connection = profile.connect().unwrap();
        Self {
            connection,
            stop,
            socket_path,
            handle: Some(handle),
        }
    }
}

impl Drop for PrivateProfileServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = UnixStream::connect(&self.socket_path);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn serve_one(
    mut stream: UnixStream,
    profile_id: &str,
    instance_id: &str,
    machine_id: &str,
    handler: &RequestHandler,
) {
    let Ok(cloned) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(cloned);
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let mut parts = line.split_whitespace();
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
        return;
    };
    let (method, target) = (method.to_owned(), target.to_owned());
    let mut content_len = 0usize;
    loop {
        let mut hdr = String::new();
        if reader.read_line(&mut hdr).unwrap_or(0) == 0 || hdr == "\r\n" || hdr == "\n" {
            break;
        }
        if let Some((k, v)) = hdr.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            content_len = v.trim().parse().unwrap_or(0);
        }
    }
    if content_len > 0 {
        let mut sink = vec![0u8; content_len.min(64 * 1024)];
        let mut left = content_len;
        while left > 0 {
            let want = left.min(sink.len());
            match reader.read(&mut sink[..want]) {
                Ok(0) | Err(_) => break,
                Ok(n) => left -= n,
            }
        }
    }
    let (status, content_type, body) = match (method.as_str(), target.as_str()) {
        ("GET", "/health") => (
            200,
            "application/json",
            br#"{"status":"ok","version":"0.3.0"}"#.to_vec(),
        ),
        ("GET", "/api/profile") => (
            200,
            "application/json",
            serde_json::to_vec(&json!({
                "protocol_version": 2,
                "profile_id": profile_id,
                "instance_id": instance_id,
                "machine": {"id": machine_id},
            }))
            .unwrap(),
        ),
        _ => handler(&method, &target),
    };
    let reason = if status == 200 { "OK" } else { "Error" };
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(&body);
    let _ = stream.flush();
}
