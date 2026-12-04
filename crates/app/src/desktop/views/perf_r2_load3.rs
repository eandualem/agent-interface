//! Load 3 headless `--release` performance benchmarks:
//! - `perf_r2_load3_conversation_poll_and_render`: 50/200/500 1 KiB Markdown
//!   entries + 12/50/125 attachments benchmarking unchanged poll `drawn()`
//!   clones, `markdown::authored` parsing, and 49x `kept_images` scans.
//! - `perf_r2_load3_images`: 48 thumbnail fetches+decodes (1024x768 PNG &
//!   4096x3072 JPEG over private UDS), clipboard non-PNG -> PNG -> thumbnail
//!   `load()`, and 12 full-window `FULL=3840` decodes.

use std::{
    collections::{HashMap, VecDeque},
    fmt::Write as _,
    hint::black_box,
    io::Cursor,
    sync::Arc,
    time::Instant,
};

use agent_interface_roster::conversations::{
    self as stored, Attachment, Author, Body, Client, Conversation as StoredConversation, Delivery,
    Entry, Kind, Participant,
};
use serde_json::json;

use super::{Redelivery, images, kept_images};
use crate::{
    desktop::views::markdown,
    perf_r2_common::{PrivateProfileServer, emit_report, sha256_hex},
};

fn build_markdown_body(index: usize) -> String {
    let mut text = format!(
        "### Message {index}\n\nChecking **bold**, _italic_, `code_{index}`, and a [link](https://example.invalid/{index}).\n\n\
         - Bullet one with measurement `{}`\n\
         - Bullet two with rendering details\n\n\
         ```rust\nfn entry_{index}(x: usize) -> usize {{ x + {index} }}\n```\n\n",
        index * 13
    );
    while text.len() < 1000 {
        let _ = write!(
            text,
            "Structured paragraph text for benchmark entry {index} exercising inline Markdown parsing and layout. "
        );
    }
    text.truncate(1024);
    text
}

fn build_entries(count: usize, attachments: usize) -> Vec<Entry> {
    let mut entries = Vec::with_capacity(count);
    let owners = count.div_ceil(2).max(1);
    for i in 0..count {
        let owner = i.is_multiple_of(2);
        let mut atts = Vec::new();
        if owner && attachments > 0 {
            let slot = i / 2;
            let start = slot * attachments / owners;
            let end = ((slot + 1) * attachments / owners).min(attachments);
            for att in start..end.min(start + 4) {
                atts.push(Attachment {
                    attachment_id: format!("c0{:030x}", att + 1),
                    media_type: if att.is_multiple_of(2) {
                        "image/png".into()
                    } else {
                        "image/jpeg".into()
                    },
                    bytes: 65_536,
                });
            }
        }
        entries.push(Entry {
            id: i as u64 + 1,
            body: Body::Message {
                text: build_markdown_body(i),
                recipient: None,
                in_reply_to: None,
                resulting_revision_id: None,
                delivery: owner.then_some(Delivery::Delivered),
                attachments: atts,
            },
            created_at: format!("2026-12-04T09:{:02}:{:02}Z", (i / 60) % 60, i % 60),
            author: if owner {
                Author::Owner
            } else {
                Author::Agent {
                    agent_id: "a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0".into(),
                    name: "perf".into(),
                }
            },
            anchor: None,
        });
    }
    entries
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_load3_conversation_poll_and_render() {
    let warmups = 2;
    let runs = 10;
    for (n_entries, n_attachments) in [(50usize, 12usize), (200, 50), (500, 125)] {
        let all = build_entries(n_entries, n_attachments);
        let split = all.len().saturating_sub(50);
        let earlier = all[..split].to_vec();
        let page = StoredConversation {
            kind: Kind::Document,
            artifact_id: "d0000000000000000000000000000001".into(),
            responsible: Participant {
                agent_id: "a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0".into(),
                name: "perf".into(),
                status: "active".into(),
                responsible: true,
            },
            participants: Vec::new(),
            total: n_entries as u64,
            unread: 0,
            read_through: Some(n_entries as u64),
            entries: all[split..].to_vec(),
            older: None,
        };
        let redelivery: HashMap<u64, Redelivery> = HashMap::new();

        // 1. Unchanged poll `drawn()` snapshot clone (before + after comparison).
        let mut drawn_samples = Vec::with_capacity(runs);
        for iter in 0..(warmups + runs) {
            let t0 = Instant::now();
            for _ in 0..20 {
                let before = (
                    Some(true),
                    Some(page.clone()),
                    earlier.clone(),
                    Some(n_entries as u64),
                    redelivery.clone(),
                );
                let after = (
                    Some(true),
                    Some(page.clone()),
                    earlier.clone(),
                    Some(n_entries as u64),
                    redelivery.clone(),
                );
                assert!(black_box(before == after));
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0 / 20.0;
            if iter >= warmups {
                drawn_samples.push(ms);
            }
        }
        let drawn_sha = sha256_hex(
            earlier
                .iter()
                .chain(&page.entries)
                .map(|e| e.id.to_string())
                .collect::<Vec<_>>()
                .join(",")
                .as_bytes(),
        );
        emit_report(
            &format!("perf_r2_load3_conversation_poll_and_render/drawn_clone_{n_entries}"),
            warmups,
            &drawn_samples,
            json!({"entries": n_entries, "attachments": n_attachments, "clones_per_poll": 2, "sha256": drawn_sha}),
        );

        // 2. Markdown parsing across all loaded entries (`markdown::authored`).
        let mut md_samples = Vec::with_capacity(runs);
        let mut blocks_total = 0usize;
        let mut md_sha = String::new();
        for iter in 0..(warmups + runs) {
            let t0 = Instant::now();
            let mut blocks = 0usize;
            let mut counts = Vec::new();
            for entry in earlier.iter().chain(&page.entries) {
                if let Body::Message { text, .. } = &entry.body {
                    let doc = markdown::authored(text);
                    blocks += doc.len();
                    if iter == 0 {
                        counts.push(doc.len().to_string());
                    }
                }
            }
            blocks_total = black_box(blocks);
            if iter == 0 {
                md_sha = sha256_hex(counts.join(",").as_bytes());
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            if iter >= warmups {
                md_samples.push(ms);
            }
        }
        emit_report(
            &format!("perf_r2_load3_conversation_poll_and_render/markdown_parse_{n_entries}"),
            warmups,
            &md_samples,
            json!({"entries": n_entries, "parsed_blocks": blocks_total, "sha256": md_sha}),
        );

        // 3. 49x `wanted_images()` / `kept_images()` scan across all loaded entries.
        let mut requested = VecDeque::new();
        requested.push_back(format!("c0{:030x}", 1));
        let mut wanted_samples = Vec::with_capacity(runs);
        let mut kept_len = 0usize;
        let mut kept_digest = String::new();
        for iter in 0..(warmups + runs) {
            let t0 = Instant::now();
            for _ in 0..49 {
                let held: Vec<&str> = earlier
                    .iter()
                    .chain(&page.entries)
                    .filter_map(|entry| match &entry.body {
                        Body::Message { attachments, .. } => Some(attachments),
                        _ => None,
                    })
                    .flatten()
                    .rev()
                    .map(|att| att.attachment_id.as_str())
                    .collect();
                let kept = kept_images(&held, &requested);
                kept_len = black_box(kept.len());
                if iter == 0 && kept_digest.is_empty() {
                    kept_digest = sha256_hex(kept.join(",").as_bytes());
                }
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            if iter >= warmups {
                wanted_samples.push(ms);
            }
        }
        emit_report(
            &format!("perf_r2_load3_conversation_poll_and_render/wanted_images_49x_{n_entries}"),
            warmups,
            &wanted_samples,
            json!({"entries": n_entries, "attachments": n_attachments, "kept": kept_len, "sha256": kept_digest}),
        );
    }
}

fn make_gradient_rgb(width: u32, height: u32) -> image::DynamicImage {
    let buf = image::RgbImage::from_fn(width, height, |x, y| {
        image::Rgb([
            ((x * 255 / width.max(1)) ^ (y & 0x3f)) as u8,
            ((y * 255 / height.max(1)) ^ (x & 0x3f)) as u8,
            (((x + y) * 127 / (width + height).max(1)) + 32) as u8,
        ])
    });
    image::DynamicImage::ImageRgb8(buf)
}

fn encode_image(img: &image::DynamicImage, format: image::ImageFormat) -> Vec<u8> {
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), format).unwrap();
    out
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_load3_images() {
    let png_1024 = Arc::new(encode_image(
        &make_gradient_rgb(1024, 768),
        image::ImageFormat::Png,
    ));
    let jpeg_4096 = Arc::new(encode_image(
        &make_gradient_rgb(4096, 3072),
        image::ImageFormat::Jpeg,
    ));
    let tiff_1024 = encode_image(&make_gradient_rgb(1024, 768), image::ImageFormat::Tiff);

    let dir = tempfile::tempdir().unwrap();
    let png_ref = Arc::clone(&png_1024);
    let jpg_ref = Arc::clone(&jpeg_4096);
    let server = PrivateProfileServer::start(dir.path(), move |method, target| {
        if method == "GET" && target.contains("/attachments/png-") {
            (200, "image/png", (*png_ref).clone())
        } else if method == "GET" && target.contains("/attachments/jpg-") {
            (200, "image/jpeg", (*jpg_ref).clone())
        } else {
            (404, "application/json", b"{}".to_vec())
        }
    });
    let identity = server.connection.identity().clone();
    let client = Client::new(
        server.connection.clone(),
        &identity,
        stored::Kind::Document,
        "d0000000000000000000000000000001".into(),
    )
    .unwrap();

    // 1. 48 thumbnail fetches + decodes (24x 1024x768 PNG + 24x 4096x3072 JPEG over private UDS).
    let warmups = 1;
    let runs = 3;
    let mut thumb_samples = Vec::with_capacity(runs);
    let mut decoded_ok = 0usize;
    let mut thumb_dims_sha = String::new();
    for iter in 0..(warmups + runs) {
        let t0 = Instant::now();
        let mut count = 0usize;
        let mut dims = Vec::new();
        for i in 0usize..48 {
            let id = if i.is_multiple_of(2) {
                format!("png-{i:02}")
            } else {
                format!("jpg-{i:02}")
            };
            let bytes = client.image(&id).unwrap();
            let thumb = images::still(&bytes, images::THUMBNAIL).expect("thumbnail decode");
            let sz = thumb.size(0);
            assert!(
                sz.width.0 <= images::THUMBNAIL as i32 && sz.height.0 <= images::THUMBNAIL as i32
            );
            if iter == 0 {
                dims.push(format!("{}:{}x{}", id, sz.width.0, sz.height.0));
            }
            count += 1;
        }
        if iter == 0 {
            thumb_dims_sha = sha256_hex(dims.join(",").as_bytes());
        }
        decoded_ok = count;
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        if iter >= warmups {
            thumb_samples.push(ms);
        }
    }
    emit_report(
        "perf_r2_load3_images/fetch_and_decode_48_thumbnails",
        warmups,
        &thumb_samples,
        json!({
            "thumbnails": decoded_ok,
            "png_1024_bytes": png_1024.len(),
            "jpeg_4096_bytes": jpeg_4096.len(),
            "sha256": thumb_dims_sha,
        }),
    );

    // 2. Clipboard non-PNG (TIFF) -> PNG -> thumbnail load().
    let mut clip_samples = Vec::with_capacity(5);
    let mut png_out_bytes = 0usize;
    let mut clip_sha = String::new();
    for iter in 0..6 {
        let t0 = Instant::now();
        let picked = images::load(images::Source::Bytes(tiff_1024.clone())).unwrap();
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(picked.media_type, "image/png");
        png_out_bytes = picked.bytes.len();
        if iter == 0 {
            clip_sha = sha256_hex(&picked.bytes);
        }
        if iter >= 1 {
            clip_samples.push(ms);
        }
    }
    emit_report(
        "perf_r2_load3_images/clipboard_tiff_to_png_load",
        1,
        &clip_samples,
        json!({"tiff_bytes": tiff_1024.len(), "png_bytes": png_out_bytes, "sha256": clip_sha}),
    );

    // 3. 12 full-window FULL=3840 decodes (alternating 1024x768 PNG and 4096x3072 JPEG).
    let mut full_samples = Vec::with_capacity(3);
    let mut full_sha = String::new();
    for iter in 0..4 {
        let t0 = Instant::now();
        let mut dims = Vec::new();
        for i in 0usize..12 {
            let bytes = if i.is_multiple_of(2) {
                &png_1024
            } else {
                &jpeg_4096
            };
            let full = images::still(bytes, images::FULL).expect("full decode");
            let sz = full.size(0);
            assert!(sz.width.0 <= images::FULL as i32 && sz.height.0 <= images::FULL as i32);
            if iter == 0 {
                dims.push(format!("{}x{}", sz.width.0, sz.height.0));
            }
        }
        if iter == 0 {
            full_sha = sha256_hex(dims.join(",").as_bytes());
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        if iter >= 1 {
            full_samples.push(ms);
        }
    }
    emit_report(
        "perf_r2_load3_images/decode_12_full_window_3840",
        1,
        &full_samples,
        json!({"decodes": 12, "max_side": images::FULL, "sha256": full_sha}),
    );
}
