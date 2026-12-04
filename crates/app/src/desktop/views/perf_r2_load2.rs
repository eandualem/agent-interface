//! Load 2 headless `--release` performance benchmarks:
//! - `perf_r2_load2_parked_reveal`: 20 parked-tab A<->B reveals on two 32 MiB Documents
//! - `perf_r2_load2_json_tree`: tagged JSON tree rendering (4x512 KiB, depth-48, >1 MiB fallback)
//! - `perf_r2_load2_doc_scan_and_memory`: 4/16/32 MiB decode + scan + transform + RSS delta
//! - `perf_r2_load2_git_code_figures`: 64 warm-cache excerpts from 1 commit in a temp git repo

use std::{
    cell::Cell,
    fmt::Write as _,
    process::Command,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use agent_interface_roster::views::{self, content};
use serde_json::json;

use super::{State, revision};
use crate::{
    code_figures::{self, Until},
    desktop::views::{apply_read, reports, show_source, source::Source},
    perf_r2_common::{
        PrivateProfileServer, Rng, current_phys_footprint_bytes, current_rss_bytes, emit_report,
        sha256_hex, synth_deep_json_doc, synth_dense_json_block, synth_document_html,
    },
    roster::ViewUpdate,
};

const JSON_VIEW_MARKER: &str = r#"<div class="ai-json" dir="ltr">"#;
const JSON_TAG_OPEN: &str = r#"<pre data-backbone-json="1">"#;
const JSON_TAG_CLOSE: &str = "</pre>";

fn fallback_json_blocks(html: &str) -> (usize, usize) {
    let mut count = 0usize;
    let mut bytes = 0usize;
    let mut rest = html;
    while let Some(pos) = rest.find(JSON_TAG_OPEN) {
        let after_open = &rest[pos + JSON_TAG_OPEN.len()..];
        let Some(end) = after_open.find(JSON_TAG_CLOSE) else {
            break;
        };
        let inner = &after_open[..end];
        if !inner.starts_with(JSON_VIEW_MARKER) {
            count += 1;
            bytes += inner.len();
        }
        rest = &after_open[end + JSON_TAG_CLOSE.len()..];
    }
    (count, bytes)
}

fn synth_dense_json_doc(seed: u64, bytes: usize, blocks: usize, block_bytes: usize) -> String {
    let mut html = String::with_capacity(bytes);
    let _ = write!(
        html,
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Dense {seed}</title></head><body><main>"
    );
    let tail = "</main></body></html>";
    let mut rng = Rng(seed);
    for idx in 0..blocks {
        let budget = bytes.saturating_sub(tail.len() + html.len());
        let block = synth_dense_json_block(&mut rng, idx, block_bytes.min(budget));
        if block.is_empty() {
            break;
        }
        html.push_str(&block);
    }
    let pad = bytes.saturating_sub(html.len() + tail.len());
    html.extend(std::iter::repeat_n(' ', pad));
    html.push_str(tail);
    html
}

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
    source: &Source,
    signal: &(Mutex<u64>, Condvar),
    seen: &mut u64,
    timeout: Duration,
) -> Option<ViewUpdate> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(update) = source.take_update() {
            return Some(update);
        }
        let mut guard = signal.0.lock().unwrap();
        if *guard == *seen {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                drop(guard);
                return source.take_update();
            }
            let (next, _) = signal.1.wait_timeout(guard, left).unwrap();
            guard = next;
        }
        *seen = *guard;
        drop(guard);
    }
}

struct ParkedDocPane {
    request: views::Request,
    visible: Cell<bool>,
    source: Source,
    signal: Arc<(Mutex<u64>, Condvar)>,
    seen: u64,
    data: Option<views::Data>,
    error: Option<&'static str>,
    read_at: Option<Instant>,
    reports: reports::State,
    documents: State,
}

impl ParkedDocPane {
    fn start(connection: &agent_interface_roster::profiles::Connection, id: u64) -> Self {
        let request = views::Request::Document(id);
        let signal = Arc::new((Mutex::new(0u64), Condvar::new()));
        let wake = Arc::clone(&signal);
        let source = Source::start(
            connection,
            request.clone(),
            Duration::from_secs(60),
            move || {
                let mut g = wake.0.lock().unwrap();
                *g += 1;
                wake.1.notify_all();
            },
        )
        .unwrap();
        Self {
            request,
            visible: Cell::new(true),
            source,
            signal,
            seen: 0,
            data: None,
            error: None,
            read_at: None,
            reports: reports::State::default(),
            documents: State::default(),
        }
    }

    fn settle_initial(&mut self) {
        let (req, update) = wait_source_update(
            &self.source,
            &self.signal,
            &mut self.seen,
            Duration::from_secs(30),
        )
        .expect("initial document fetch must arrive");
        assert_eq!(req, self.request);
        let (served, needs_page, key, page) = match &update {
            Ok(views::Data::Document(doc)) => {
                let served = self.documents.error.take().is_some()
                    || self.documents.loaded.as_ref() != Some(doc);
                let needs_page = self.documents.load(doc);
                let key = revision(doc);
                let page = Arc::<str>::from(&*doc.html);
                (served, needs_page, key, page)
            }
            other => panic!("expected Ok(Data::Document) on initial settle, got {other:?}"),
        };
        assert!(served && needs_page);
        assert!(self.documents.finish(key, page));
        let changed = apply_read(
            &mut self.data,
            &mut self.error,
            &mut self.read_at,
            &mut self.reports,
            update,
        );
        assert!(changed);
        assert!(self.documents.page().is_some());
    }
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_load2_parked_reveal() {
    let dir = tempfile::tempdir().unwrap();
    let size = 32 * 1024 * 1024;
    let html_a = synth_document_html(101, size, false, 0, 0);
    let html_b = synth_document_html(102, size, false, 0, 0);
    let html_a_len = html_a.len();
    let html_b_len = html_b.len();
    let expected_sha_a = sha256_hex(html_a.as_bytes());
    let expected_sha_b = sha256_hex(html_b.as_bytes());
    let doc_a = Arc::new(build_doc_envelope(
        1,
        "d0000000000000000000000000000001",
        &html_a,
    ));
    let doc_b = Arc::new(build_doc_envelope(
        2,
        "d0000000000000000000000000000002",
        &html_b,
    ));
    drop(html_a);
    drop(html_b);
    let detail_gets = Arc::new(AtomicUsize::new(0));
    let detail_wire_bytes = Arc::new(AtomicU64::new(0));
    let history_gets = Arc::new(AtomicUsize::new(0));
    let other_gets = Arc::new(AtomicUsize::new(0));
    let (a_ref, b_ref, gets_ref, bytes_ref, hist_ref, other_ref) = (
        Arc::clone(&doc_a),
        Arc::clone(&doc_b),
        Arc::clone(&detail_gets),
        Arc::clone(&detail_wire_bytes),
        Arc::clone(&history_gets),
        Arc::clone(&other_gets),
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
        } else if method == "GET" && target.starts_with("/api/documents") {
            hist_ref.fetch_add(1, Ordering::Relaxed);
            (404, "application/json", b"{}".to_vec())
        } else {
            other_ref.fetch_add(1, Ordering::Relaxed);
            (404, "application/json", b"{}".to_vec())
        }
    });

    let mut pane_a = ParkedDocPane::start(&server.connection, 1);
    let mut pane_b = ParkedDocPane::start(&server.connection, 2);
    pane_a.settle_initial();
    pane_b.settle_initial();
    assert_eq!(detail_gets.load(Ordering::Relaxed), 2);
    assert_eq!(history_gets.load(Ordering::Relaxed), 0);
    assert_eq!(other_gets.load(Ordering::Relaxed), 0);
    let _ = show_source(&pane_a.visible, Some(&pane_a.source), false, true);
    let _ = show_source(&pane_b.visible, Some(&pane_b.source), false, true);

    // Reset counters after initial settle, then run 20 parked-tab A<->B reveals.
    detail_gets.store(0, Ordering::Relaxed);
    detail_wire_bytes.store(0, Ordering::Relaxed);
    let mut samples = Vec::with_capacity(20);
    let mut ui_compare_execs = 0usize;
    let mut ui_compare_bytes_est = 0u64;
    let mut fetch_reveals = 0usize;
    let mut retained_hits = 0usize;
    let mut served_reveals = 0usize;
    let mut changed_reveals = 0usize;
    let mut transcript = String::new();
    for step in 0usize..20 {
        let (active, inactive, expected_id, expected_len, expected_sha) = if step.is_multiple_of(2)
        {
            (&mut pane_a, &mut pane_b, 1u64, html_a_len, &expected_sha_a)
        } else {
            (&mut pane_b, &mut pane_a, 2u64, html_b_len, &expected_sha_b)
        };
        let t0 = Instant::now();
        let _ = show_source(&inactive.visible, Some(&inactive.source), false, true);
        let gen_before = active.source.generation();
        let appeared = show_source(&active.visible, Some(&active.source), true, true);
        assert!(appeared, "parked pane must become visible on reveal {step}");
        let gen_after = active.source.generation();
        let fetch_started = gen_after != gen_before;
        let (served, changed) = if fetch_started {
            assert!(gen_after > gen_before);
            fetch_reveals += 1;
            let (req, update) = wait_source_update(
                &active.source,
                &active.signal,
                &mut active.seen,
                Duration::from_secs(30),
            )
            .expect("started parked-reveal fetch must deliver an update");
            assert_eq!(req, active.request, "unexpected request on reveal {step}");
            let doc = match &update {
                Ok(views::Data::Document(doc)) => doc,
                other => panic!("expected Ok(Data::Document) on reveal {step}, got {other:?}"),
            };
            let prev_doc_bytes = active
                .documents
                .loaded
                .as_ref()
                .map_or(0, |prev| prev.html.len() as u64);
            let prev_data_bytes = match active.data.as_ref() {
                Some(views::Data::Document(prev)) => prev.html.len() as u64,
                _ => 0,
            };
            let served = active.documents.error.take().is_some()
                || active.documents.loaded.as_ref() != Some(doc);
            let needs_page = active.documents.load(doc);
            let changed = apply_read(
                &mut active.data,
                &mut active.error,
                &mut active.read_at,
                &mut active.reports,
                update,
            );
            assert!(
                !needs_page,
                "re-fetched immutable revision must reuse served page on reveal {step}"
            );
            ui_compare_execs += 2;
            ui_compare_bytes_est += prev_doc_bytes + prev_data_bytes;
            (served, changed)
        } else {
            retained_hits += 1;
            assert!(
                active.source.take_update().is_none(),
                "retained hit must not queue a fetch update on reveal {step}"
            );
            (false, false)
        };
        let visible_doc = match active.data.as_ref() {
            Some(views::Data::Document(doc)) => doc,
            other => panic!("missing visible Data::Document on reveal {step}: {other:?}"),
        };
        let loaded_doc = active
            .documents
            .loaded
            .as_ref()
            .expect("documents.loaded must hold visible document");
        let served_page = active
            .documents
            .page()
            .expect("documents.page() must hold served page");
        assert_eq!(visible_doc.metadata.id, expected_id);
        assert_eq!(loaded_doc.metadata.id, expected_id);
        assert_eq!(visible_doc.html.len(), expected_len);
        assert_eq!(loaded_doc.html.len(), expected_len);
        assert_eq!(served_page.len(), expected_len);
        samples.push(t0.elapsed().as_secs_f64() * 1000.0);

        if served {
            served_reveals += 1;
        }
        if changed {
            changed_reveals += 1;
        }
        let visible_sha = sha256_hex(visible_doc.html.as_bytes());
        let loaded_sha = sha256_hex(loaded_doc.html.as_bytes());
        let page_sha = sha256_hex(served_page.as_bytes());
        assert_eq!(&visible_sha, expected_sha);
        assert_eq!(&loaded_sha, expected_sha);
        assert_eq!(&page_sha, expected_sha);
        let _ = writeln!(
            transcript,
            "{step}:{expected_id}:{expected_len}:{served}:{changed}:{visible_sha}:{page_sha}"
        );
    }
    assert_eq!(history_gets.load(Ordering::Relaxed), 0);
    assert_eq!(other_gets.load(Ordering::Relaxed), 0);
    let combined_sha = sha256_hex(transcript.as_bytes());
    emit_report(
        "perf_r2_load2_parked_reveal",
        0,
        &samples,
        json!({
            "reveals": 20,
            "doc_bytes": size,
            "fetch_reveals": fetch_reveals,
            "retained_hits": retained_hits,
            "served_reveals": served_reveals,
            "changed_reveals": changed_reveals,
            "detail_gets": detail_gets.load(Ordering::Relaxed),
            "detail_wire_bytes": detail_wire_bytes.load(Ordering::Relaxed),
            "history_gets": history_gets.load(Ordering::Relaxed),
            "ui_compare_execs": ui_compare_execs,
            "ui_compare_bytes_est": ui_compare_bytes_est,
            "sha256": combined_sha,
            "sha256_a": expected_sha_a,
            "sha256_b": expected_sha_b,
        }),
    );
}

#[test]
fn perf_r2_load2_json_depth_and_fallback_helpers() {
    let until = Until::new(Instant::now() + Duration::from_secs(30));
    let depth48 = synth_deep_json_doc(48);
    let out48 = code_figures::transform(&depth48, &[], &until).expect("depth 48 must transform");
    assert_eq!(out48.matches(JSON_VIEW_MARKER).count(), 1);
    assert_eq!(fallback_json_blocks(&out48), (0, 0));

    let depth65 = synth_deep_json_doc(65);
    assert!(
        code_figures::transform(&depth65, &[], &until).is_none(),
        "depth 65 must exceed MAX_DEPTH=64 and fall back"
    );
    let (fb_count, fb_bytes) = fallback_json_blocks(&depth65);
    assert_eq!(fb_count, 1);
    assert!(fb_bytes > 0);
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_load2_json_tree() {
    let doc_4m = synth_document_html(532, 4 * 1024 * 1024, false, 4, 512 * 1024);
    let doc_32m = synth_document_html(533, 32 * 1024 * 1024, false, 4, 512 * 1024);
    let doc_4m_dense = synth_dense_json_doc(534, 4 * 1024 * 1024, 4, 512 * 1024);
    let doc_deep_48 = synth_deep_json_doc(48);
    let doc_deep_65 = synth_deep_json_doc(65);
    // >1 MiB single JSON block fallback (exceeds SOURCE_LIMIT).
    let mut big_json = String::from("<!doctype html><html><body><pre data-backbone-json=\"1\">[");
    for i in 0..110_000 {
        if i > 0 {
            big_json.push(',');
        }
        big_json.push_str("1234567890");
    }
    big_json.push_str("]</pre></body></html>");

    type JsonTreeCase<'a> = (&'a str, &'a str, bool, Option<(usize, usize)>);
    // (label, html, expect_transformed, expected_blocks: Option<(transformed, fallback)>)
    let cases: [JsonTreeCase<'_>; 6] = [
        ("4mib_4x512k", &doc_4m, true, Some((4, 0))),
        ("32mib_4x512k", &doc_32m, true, Some((4, 0))),
        (
            "4mib_4x512k_dense_partial_fallback",
            &doc_4m_dense,
            true,
            None,
        ),
        ("depth48", &doc_deep_48, true, Some((1, 0))),
        ("depth65_limit_fallback", &doc_deep_65, false, Some((0, 1))),
        ("over_1mib_fallback", &big_json, false, Some((0, 1))),
    ];

    for (label, html, expect_transformed, expected_counts) in cases {
        let warmups = 1;
        let runs = 5;
        let mut samples = Vec::with_capacity(runs);
        let mut digest = String::new();
        let mut out_len = 0usize;
        let mut transformed_blocks = 0usize;
        let mut fallback_blocks = 0usize;
        let mut fallback_bytes = 0usize;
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
                let text = out.as_deref().unwrap_or(html);
                transformed_blocks = text.matches(JSON_VIEW_MARKER).count();
                let (fb_count, fb_bytes) = fallback_json_blocks(text);
                fallback_blocks = fb_count;
                fallback_bytes = fb_bytes;
                if let Some((want_tr, want_fb)) = expected_counts {
                    assert_eq!(
                        transformed_blocks, want_tr,
                        "case {label} transformed JSON block count mismatch"
                    );
                    assert_eq!(
                        fallback_blocks, want_fb,
                        "case {label} fallback JSON block count mismatch"
                    );
                } else {
                    // Partial-fallback case: at least one tree rendered and at least one
                    // fell back under the shared 8 MiB VIEW_LIMIT budget, summing to 4.
                    assert!(
                        transformed_blocks > 0 && fallback_blocks > 0,
                        "case {label} expected partial fallback, got {transformed_blocks} transformed / {fallback_blocks} fallback"
                    );
                    assert_eq!(transformed_blocks + fallback_blocks, 4);
                    assert!(fallback_bytes > 0);
                }
                digest = sha256_hex(text.as_bytes());
                out_len = text.len();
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
                "transformed_blocks": transformed_blocks,
                "fallback_blocks": fallback_blocks,
                "fallback_bytes": fallback_bytes,
                "sha256": digest,
            }),
        );
    }
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_load2_doc_scan_and_memory() {
    let dir = tempfile::tempdir().unwrap();
    // (label, size, ordinary_figures, json_blocks, json_bytes, expect_transformed_blocks)
    let specs: [(&str, usize, bool, usize, usize, usize); 6] = [
        ("4mib_plain_img", 4 * 1024 * 1024, false, 0, 0, 0),
        ("4mib_figure_img", 4 * 1024 * 1024, true, 0, 0, 0),
        ("16mib_plain_img", 16 * 1024 * 1024, false, 0, 0, 0),
        ("16mib_figure_img", 16 * 1024 * 1024, true, 0, 0, 0),
        ("32mib_figure_img", 32 * 1024 * 1024, true, 0, 0, 0),
        (
            "32mib_tagged_json",
            32 * 1024 * 1024,
            false,
            2,
            256 * 1024,
            2,
        ),
    ];

    for (idx, (label, size, ordinary_figures, json_blocks, json_bytes, expect_trees)) in
        specs.into_iter().enumerate()
    {
        let id = idx as u64 + 1;
        let doc_id = format!("d0{:030x}", id);
        let html = synth_document_html(700 + id, size, ordinary_figures, json_blocks, json_bytes);
        let expected_input_sha = sha256_hex(html.as_bytes());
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

        let rss_before = current_rss_bytes();
        let fp_before = current_phys_footprint_bytes();
        let mut decode_samples = Vec::with_capacity(3);
        let mut transform_samples = Vec::with_capacity(3);
        let mut max_rss_checkpoint = rss_before;
        let mut max_fp_checkpoint = fp_before;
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

            assert_eq!(rev.metadata.id, id);
            assert_eq!(rev.metadata.document_id, doc_id);
            assert_eq!(rev.metadata.content_bytes, size);
            assert_eq!(rev.metadata.content_sha256, expected_input_sha);
            assert_eq!(rev.html.len(), size);
            assert_eq!(
                transformed.is_some(),
                expect_trees > 0,
                "case {label} transform outcome mismatch"
            );
            if run == 0 {
                let final_text = transformed.as_deref().unwrap_or(&rev.html);
                assert_eq!(
                    final_text.matches(JSON_VIEW_MARKER).count(),
                    expect_trees,
                    "case {label} rendered JSON tree count mismatch"
                );
                assert_eq!(
                    fallback_json_blocks(final_text).0,
                    0,
                    "case {label} unexpected fallback JSON block"
                );
                sha = sha256_hex(final_text.as_bytes());
            }
            if let Some(rss) = current_rss_bytes() {
                max_rss_checkpoint = Some(max_rss_checkpoint.map_or(rss, |cur| cur.max(rss)));
            }
            if let Some(fp) = current_phys_footprint_bytes() {
                max_fp_checkpoint = Some(max_fp_checkpoint.map_or(fp, |cur| cur.max(fp)));
            }
            decode_samples.push(decode_ms);
            transform_samples.push(transform_ms);
        }
        drop(server);
        drop(wire);
        let rss_after = current_rss_bytes();
        decode_samples.sort_by(|a, b| a.total_cmp(b));
        let decode_median_ms = (decode_samples[decode_samples.len() / 2] * 1000.0).round() / 1000.0;
        let to_mib = |opt: Option<u64>| opt.map(|v| v / (1024 * 1024));
        let fp_delta_mib = match (max_fp_checkpoint, fp_before) {
            (Some(hi), Some(lo)) => Some(hi.saturating_sub(lo) / (1024 * 1024)),
            _ => None,
        };
        emit_report(
            &format!("perf_r2_load2_doc_scan_and_memory/{label}"),
            0,
            &transform_samples,
            json!({
                "doc_bytes": size,
                "transformed_blocks": expect_trees,
                "decode_median_ms": decode_median_ms,
                "rss_checkpoint_before_mib": to_mib(rss_before),
                "rss_checkpoint_after_transform_max_mib": to_mib(max_rss_checkpoint),
                "rss_checkpoint_after_drop_mib": to_mib(rss_after),
                "phys_footprint_checkpoint_delta_mib": fp_delta_mib,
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
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "Perf")
            .env("GIT_AUTHOR_EMAIL", "perf@example.invalid")
            .env("GIT_AUTHOR_DATE", "2026-12-04T00:00:00Z")
            .env("GIT_COMMITTER_NAME", "Perf")
            .env("GIT_COMMITTER_EMAIL", "perf@example.invalid")
            .env("GIT_COMMITTER_DATE", "2026-12-04T00:00:00Z")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    run_git(&["init", "-q", "--object-format=sha1", "-b", "main"]);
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
    run_git(&[
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-q",
        "-m",
        "initial",
    ]);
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
    let served_figures = cold_out.matches(r#"<table class="ai-git-lines">"#).count();
    assert_eq!(
        served_figures, 64,
        "all 64 git code excerpts must be served"
    );
    for i in 0..64 {
        let start = (i * 2) + 1;
        let end = start + 1;
        assert!(
            cold_out.contains(&format!("pub fn line_{start}()")),
            "missing served excerpt line {start}"
        );
        assert!(
            cold_out.contains(&format!("pub fn line_{end}()")),
            "missing served excerpt line {end}"
        );
    }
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
            "figures": served_figures,
            "commit": commit,
            "cold_ms": (cold_ms * 1000.0).round() / 1000.0,
            "sha256": oracle_sha,
        }),
    );
}
