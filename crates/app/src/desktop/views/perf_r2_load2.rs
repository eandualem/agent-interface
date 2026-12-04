//! Load 2 headless `--release` performance benchmarks:
//! - `perf_r2_load2_parked_reveal`: 20 parked-tab A<->B reveals on two 32 MiB Documents
//! - `perf_r2_load2_json_tree`: tagged JSON tree rendering (4x512 KiB, depth-48, >1 MiB fallback)
//! - `perf_r2_load2_doc_scan_and_memory`: 4/16/32 MiB decode + scan + transform + RSS delta
//! - `perf_r2_load2_git_code_figures`: 64 warm-cache excerpts from 1 commit in a temp git repo

use std::{
    process::Command,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use agent_interface_roster::views::content;
use serde_json::json;

use super::State;
use crate::{
    code_figures::{self, Until},
    perf_r2_common::{
        PrivateProfileServer, current_phys_footprint_bytes, current_rss_bytes, emit_report,
        sha256_hex, synth_deep_json_doc, synth_document_html,
    },
    roster::BoundContentSource,
};

fn build_doc_envelope(id: u64, doc_id: &str, html: &str) -> Vec<u8> {
    let sha = sha256_hex(html.as_bytes());
    let meta = serde_json::to_vec(&json!({
        "id": id,
        "document_id": doc_id,
        "author_id": "a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0",
        "author_name": "perf",
        "agent_name": null,
        "title": format!("Perf doc {id}"),
        "created_at": "2026-12-04T09:00:00Z",
        "content_bytes": html.len(),
        "content_sha256": sha,
        "supersedes_id": null,
        "superseded_by": null,
    }))
    .unwrap();
    let mut out = Vec::with_capacity(meta.len() + html.len() + html.len() / 16 + 32);
    out.extend_from_slice(&meta[..meta.len() - 1]);
    out.extend_from_slice(br#","html":"#);
    serde_json::to_writer(&mut out, html).unwrap();
    out.push(b'}');
    out
}

fn wait_source_update(
    source: &BoundContentSource,
    signal: &(Mutex<u64>, Condvar),
    seen: &mut u64,
    timeout: Duration,
) -> Option<crate::roster::BoundContentUpdate> {
    if let Some(update) = source.take_update() {
        return Some(update);
    }
    let deadline = Instant::now() + timeout;
    let mut guard = signal.0.lock().unwrap();
    while *guard == *seen {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return source.take_update();
        }
        let (next, res) = signal.1.wait_timeout(guard, left).unwrap();
        guard = next;
        if res.timed_out() {
            break;
        }
    }
    *seen = *guard;
    drop(guard);
    source.take_update()
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_load2_parked_reveal() {
    let dir = tempfile::tempdir().unwrap();
    let size = 32 * 1024 * 1024;
    let doc_a = Arc::new(build_doc_envelope(
        1,
        "d0000000000000000000000000000001",
        &synth_document_html(101, size, false, 0, 0),
    ));
    let doc_b = Arc::new(build_doc_envelope(
        2,
        "d0000000000000000000000000000002",
        &synth_document_html(102, size, false, 0, 0),
    ));
    let detail_gets = Arc::new(AtomicUsize::new(0));
    let wire_bytes = Arc::new(AtomicU64::new(0));
    let (a_ref, b_ref, gets_ref, bytes_ref) = (
        Arc::clone(&doc_a),
        Arc::clone(&doc_b),
        Arc::clone(&detail_gets),
        Arc::clone(&wire_bytes),
    );
    let server = PrivateProfileServer::start(dir.path(), move |method, target| {
        if method == "GET" && target == "/api/documents/1" {
            gets_ref.fetch_add(1, Ordering::Relaxed);
            bytes_ref.fetch_add(a_ref.len() as u64, Ordering::Relaxed);
            (200, "application/json", (*a_ref).clone())
        } else if method == "GET" && target == "/api/documents/2" {
            gets_ref.fetch_add(1, Ordering::Relaxed);
            bytes_ref.fetch_add(b_ref.len() as u64, Ordering::Relaxed);
            (200, "application/json", (*b_ref).clone())
        } else {
            (404, "application/json", b"{}".to_vec())
        }
    });

    let sig_a = Arc::new((Mutex::new(0u64), Condvar::new()));
    let sig_b = Arc::new((Mutex::new(0u64), Condvar::new()));
    let wake_a = Arc::clone(&sig_a);
    let wake_b = Arc::clone(&sig_b);
    let src_a = BoundContentSource::start(
        server.connection.clone(),
        content::Request::Document(1),
        Duration::from_secs(60),
        true,
        move || {
            let mut g = wake_a.0.lock().unwrap();
            *g += 1;
            wake_a.1.notify_all();
        },
    )
    .unwrap();
    let src_b = BoundContentSource::start(
        server.connection.clone(),
        content::Request::Document(2),
        Duration::from_secs(60),
        true,
        move || {
            let mut g = wake_b.0.lock().unwrap();
            *g += 1;
            wake_b.1.notify_all();
        },
    )
    .unwrap();

    let (mut seen_a, mut seen_b) = (0u64, 0u64);
    let mut state_a = State::default();
    let mut state_b = State::default();
    let init_a = wait_source_update(&src_a, &sig_a, &mut seen_a, Duration::from_secs(30)).unwrap();
    let init_b = wait_source_update(&src_b, &sig_b, &mut seen_b, Duration::from_secs(30)).unwrap();
    let (Ok(content::Data::Document(rev_a)), Ok(content::Data::Document(rev_b))) =
        (init_a.read.result, init_b.read.result)
    else {
        panic!("expected settled 32 MiB documents");
    };
    assert!(state_a.load(&rev_a));
    assert!(state_b.load(&rev_b));
    src_a.set_active(false);
    src_b.set_active(false);

    // Reset counters after initial settle, then run 20 parked-tab A<->B reveals.
    detail_gets.store(0, Ordering::Relaxed);
    wire_bytes.store(0, Ordering::Relaxed);
    let mut samples = Vec::with_capacity(20);
    let mut ui_compare_bytes = 0u64;
    for step in 0usize..20 {
        let t0 = Instant::now();
        let (active_src, inactive_src, sig, seen, state) = if step.is_multiple_of(2) {
            (&src_a, &src_b, &sig_a, &mut seen_a, &mut state_a)
        } else {
            (&src_b, &src_a, &sig_b, &mut seen_b, &mut state_b)
        };
        inactive_src.set_active(false);
        active_src.set_active(true);
        // Wait briefly to capture any re-fetch triggered by set_active(true).
        if let Some(upd) = wait_source_update(active_src, sig, seen, Duration::from_secs(30))
            && let Ok(content::Data::Document(next)) = upd.read.result
        {
            // Model ViewPane's `self.data == next` comparison on the UI thread.
            if let Some(prev) = &state.loaded {
                let _same = prev == &next;
                ui_compare_bytes += prev.html.len() as u64;
            }
            let _ = state.load(&next);
        }
        samples.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let sha_a = &state_a.loaded.as_ref().unwrap().metadata.content_sha256;
    let sha_b = &state_b.loaded.as_ref().unwrap().metadata.content_sha256;
    let combined_sha = sha256_hex(format!("{sha_a}:{sha_b}").as_bytes());
    emit_report(
        "perf_r2_load2_parked_reveal",
        0,
        &samples,
        json!({
            "reveals": 20,
            "doc_bytes": size,
            "detail_gets": detail_gets.load(Ordering::Relaxed),
            "wire_bytes": wire_bytes.load(Ordering::Relaxed),
            "ui_compare_bytes": ui_compare_bytes,
            "sha256": combined_sha,
            "sha256_a": sha_a,
            "sha256_b": sha_b,
        }),
    );
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_load2_json_tree() {
    let doc_4m = synth_document_html(532, 4 * 1024 * 1024, false, 4, 512 * 1024);
    let doc_32m = synth_document_html(533, 32 * 1024 * 1024, false, 4, 512 * 1024);
    let doc_deep = synth_deep_json_doc(48);
    // >1 MiB single JSON block fallback (exceeds SOURCE_LIMIT).
    let mut big_json = String::from("<!doctype html><html><body><pre data-backbone-json=\"1\">[");
    for i in 0..110_000 {
        if i > 0 {
            big_json.push(',');
        }
        big_json.push_str("1234567890");
    }
    big_json.push_str("]</pre></body></html>");

    let cases: [(&str, &str, bool); 4] = [
        ("4mib_4x512k", &doc_4m, true),
        ("32mib_4x512k", &doc_32m, true),
        ("depth48", &doc_deep, true),
        ("over_1mib_fallback", &big_json, false),
    ];

    for (label, html, expect_transformed) in cases {
        let warmups = 1;
        let runs = 5;
        let mut samples = Vec::with_capacity(runs);
        let mut digest = String::new();
        let mut out_len = 0usize;
        for iter in 0..(warmups + runs) {
            let until = Until::new(Instant::now() + Duration::from_secs(120));
            let t0 = Instant::now();
            let out = code_figures::transform(html, &[], &until);
            let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(
                out.is_some(),
                expect_transformed,
                "case {label} transform presence mismatch"
            );
            if iter == 0 {
                let bytes = out.as_deref().unwrap_or(html).as_bytes();
                digest = sha256_hex(bytes);
                out_len = bytes.len();
            }
            if iter >= warmups {
                samples.push(elapsed);
            }
        }
        emit_report(
            &format!("perf_r2_load2_json_tree/{label}"),
            warmups,
            &samples,
            json!({
                "input_bytes": html.len(),
                "output_bytes": out_len,
                "transformed": expect_transformed,
                "sha256": digest,
            }),
        );
    }
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_load2_doc_scan_and_memory() {
    let dir = tempfile::tempdir().unwrap();
    let specs: [(&str, usize, bool, usize, usize); 6] = [
        ("4mib_plain_img", 4 * 1024 * 1024, false, 0, 0),
        ("4mib_figure_img", 4 * 1024 * 1024, true, 0, 0),
        ("16mib_plain_img", 16 * 1024 * 1024, false, 0, 0),
        ("16mib_figure_img", 16 * 1024 * 1024, true, 0, 0),
        ("32mib_figure_img", 32 * 1024 * 1024, true, 0, 0),
        ("32mib_tagged_json", 32 * 1024 * 1024, false, 2, 256 * 1024),
    ];

    for (idx, (label, size, ordinary_figures, json_blocks, json_bytes)) in
        specs.into_iter().enumerate()
    {
        let id = idx as u64 + 1;
        let doc_id = format!("d0{:030x}", id);
        let html = synth_document_html(700 + id, size, ordinary_figures, json_blocks, json_bytes);
        let wire = Arc::new(build_doc_envelope(id, &doc_id, &html));
        drop(html);
        let wire_ref = Arc::clone(&wire);
        let path_expected = format!("/api/documents/{id}");
        let sub = dir.path().join(format!("s{id}"));
        std::fs::create_dir(&sub).unwrap();
        let server = PrivateProfileServer::start(&sub, move |method, target| {
            if method == "GET" && target == path_expected {
                (200, "application/json", (*wire_ref).clone())
            } else {
                (404, "application/json", b"{}".to_vec())
            }
        });

        let rss_before = current_rss_bytes().unwrap_or(0);
        let fp_before = current_phys_footprint_bytes().unwrap_or(0);
        let mut decode_samples = Vec::with_capacity(3);
        let mut transform_samples = Vec::with_capacity(3);
        let mut peak_rss = rss_before;
        let mut peak_fp = fp_before;
        let mut sha = String::new();
        for run in 0..3 {
            let t0 = Instant::now();
            let read = content::read(&server.connection, &content::Request::Document(id), &|| {
                true
            });
            let decode_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let Ok(content::Data::Document(rev)) = read.result else {
                panic!("document read failed for {label}");
            };
            let t1 = Instant::now();
            let until = Until::new(Instant::now() + Duration::from_secs(120));
            let transformed = code_figures::transform(&rev.html, &[], &until);
            let transform_ms = t1.elapsed().as_secs_f64() * 1000.0;
            if run == 0 {
                let final_bytes = transformed.as_deref().unwrap_or(&rev.html).as_bytes();
                sha = sha256_hex(final_bytes);
            }
            peak_rss = peak_rss.max(current_rss_bytes().unwrap_or(0));
            peak_fp = peak_fp.max(current_phys_footprint_bytes().unwrap_or(0));
            decode_samples.push(decode_ms);
            transform_samples.push(transform_ms);
        }
        drop(server);
        drop(wire);
        let rss_after = current_rss_bytes().unwrap_or(0);
        decode_samples.sort_by(|a, b| a.total_cmp(b));
        let decode_median_ms = (decode_samples[decode_samples.len() / 2] * 1000.0).round() / 1000.0;
        emit_report(
            &format!("perf_r2_load2_doc_scan_and_memory/{label}"),
            0,
            &transform_samples,
            json!({
                "doc_bytes": size,
                "decode_median_ms": decode_median_ms,
                "rss_before_mib": rss_before / (1024 * 1024),
                "rss_peak_mib": peak_rss / (1024 * 1024),
                "rss_after_mib": rss_after / (1024 * 1024),
                "phys_footprint_peak_delta_mib": peak_fp.saturating_sub(fp_before) / (1024 * 1024),
                "sha256": sha,
            }),
        );
    }
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_load2_git_code_figures() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let run_git = |args: &[&str]| -> String {
        let out = Command::new("git")
            .current_dir(&repo)
            .env("GIT_AUTHOR_NAME", "Perf")
            .env("GIT_AUTHOR_EMAIL", "perf@example.invalid")
            .env("GIT_COMMITTER_NAME", "Perf")
            .env("GIT_COMMITTER_EMAIL", "perf@example.invalid")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {:?} failed", args);
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    run_git(&["init", "-q"]);
    run_git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/perf-owner/perf-repo.git",
    ]);
    let mut source = String::new();
    for line in 1..=200 {
        source.push_str(&format!("pub fn line_{line}() -> usize {{ {line} }}\n"));
    }
    std::fs::write(repo.join("src.rs"), &source).unwrap();
    run_git(&["add", "src.rs"]);
    run_git(&["commit", "-q", "-m", "initial"]);
    let commit = run_git(&["rev-parse", "HEAD"]);

    let mut html = String::from("<!doctype html><html><body>");
    for i in 0..64 {
        let start = (i * 2) + 1;
        let end = start + 1;
        html.push_str(&format!(
            r#"<figure data-backbone-code="1" data-repo="perf-owner/perf-repo" data-commit="{commit}" data-path="src.rs" data-lines="{start}-{end}"></figure>"#
        ));
    }
    html.push_str("</body></html>");
    let folders = [repo.clone()];

    // Cold transform populates the session cache.
    let cold_t0 = Instant::now();
    let cold_out = code_figures::transform(
        &html,
        &folders,
        &Until::new(Instant::now() + Duration::from_secs(60)),
    )
    .expect("cold git code figures");
    let cold_ms = cold_t0.elapsed().as_secs_f64() * 1000.0;
    let oracle_sha = sha256_hex(cold_out.as_bytes());

    let warmups = 2;
    let runs = 10;
    let mut samples = Vec::with_capacity(runs);
    for iter in 0..(warmups + runs) {
        let until = Until::new(Instant::now() + Duration::from_secs(60));
        let t0 = Instant::now();
        let out = code_figures::transform(&html, &folders, &until).expect("warm git code figures");
        let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(sha256_hex(out.as_bytes()), oracle_sha);
        if iter >= warmups {
            samples.push(elapsed);
        }
    }
    emit_report(
        "perf_r2_load2_git_code_figures",
        warmups,
        &samples,
        json!({
            "figures": 64,
            "cold_ms": (cold_ms * 1000.0).round() / 1000.0,
            "sha256": oracle_sha,
        }),
    );
}
