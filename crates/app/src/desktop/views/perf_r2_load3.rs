//! Load 3 headless `--release` performance benchmarks:
//! - `perf_r2_load3_conversation_poll_and_render`: 50/200/500 1 KiB Markdown
//!   entries + 12/50/125 attachments driving real `Stored` unchanged/changed
//!   poll state + drawn-state comparison, `markdown::authored` parsing with
//!   full block/span/link digest, and 49x thumbnail selection via `kept_images`.
//! - `perf_r2_load3_images`: 48 thumbnail fetches+decodes (red/blue 1024x768
//!   PNGs, 4096x3072 JPEG, and EXIF-rotated 600x400 JPEG over private UDS),
//!   clipboard TIFF -> PNG -> thumbnail `load()`, and 12 full-window
//!   `FULL=3840` decodes, hashing actual BGRA frame pixels and dimensions.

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
use sha2::{Digest, Sha256};

use super::{Redelivery, Stored, images, kept_images};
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

type DrawnSnapshot = (
    Option<bool>,
    Option<StoredConversation>,
    Vec<Entry>,
    Option<u64>,
    HashMap<u64, Redelivery>,
);

fn stored_drawn(stored: &Stored) -> DrawnSnapshot {
    (
        stored.supported,
        stored.page.clone(),
        stored.earlier.clone(),
        stored.divider,
        stored.redelivery.clone(),
    )
}

fn stored_wanted_images(stored: &Stored, requested: &VecDeque<String>) -> Vec<String> {
    if !stored.live() {
        return Vec::new();
    }
    let held: Vec<&str> = stored
        .earlier
        .iter()
        .chain(stored.page.iter().flat_map(|page| &page.entries))
        .filter_map(|entry| match &entry.body {
            Body::Message { attachments, .. } => Some(attachments),
            _ => None,
        })
        .flatten()
        .rev()
        .map(|attachment| attachment.attachment_id.as_str())
        .collect();
    kept_images(&held, requested)
}

fn hash_stored_state(stored: &Stored, wanted: &[String], change_flags: &str) -> String {
    let mut h = Sha256::new();
    h.update(format!(
        "sup:{:?}|div:{:?}|flags:{change_flags}|",
        stored.supported, stored.divider
    ));
    if let Some(page) = &stored.page {
        h.update(format!(
            "tot:{}|unr:{}|rt:{:?}|",
            page.total, page.unread, page.read_through
        ));
    }
    for entry in stored
        .earlier
        .iter()
        .chain(stored.page.iter().flat_map(|p| &p.entries))
    {
        h.update(format!("E:{}:{}|", entry.id, entry.created_at));
        match &entry.author {
            Author::Owner => h.update("O|"),
            Author::Agent { agent_id, name } => h.update(format!("A:{agent_id}:{name}|")),
            Author::System => h.update("S|"),
        }
        match &entry.body {
            Body::Message {
                text,
                delivery,
                attachments,
                ..
            } => {
                h.update(format!("M:{delivery:?}:{}|", text.len()));
                h.update(text.as_bytes());
                for att in attachments {
                    h.update(format!("|att:{}:{}", att.attachment_id, att.media_type));
                }
                h.update("\n");
            }
            other => {
                h.update(format!("X:{other:?}\n"));
            }
        }
    }
    h.update("W:");
    for id in wanted {
        h.update(id.as_bytes());
        h.update(",");
    }
    let digest = h.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn encode_inline(inline: &markdown::Inline, h: &mut Sha256) {
    h.update(format!("I:{}:", inline.text.len()));
    h.update(inline.text.as_bytes());
    h.update(format!("|m:{}", inline.marks.len()));
    for (range, mark) in &inline.marks {
        h.update(format!("({}..{}:{mark:?})", range.start, range.end));
    }
    h.update(format!("|l:{}", inline.links.len()));
    for link in &inline.links {
        h.update(format!(
            "({}..{}:{}:{})",
            link.range.start, link.range.end, link.url, link.copy_url
        ));
    }
    h.update(";");
}

fn encode_blocks(blocks: &[markdown::Block], h: &mut Sha256) {
    h.update(format!("B[{}]", blocks.len()));
    for block in blocks {
        match block {
            markdown::Block::Heading(level, inline) => {
                h.update(format!("H{level}:"));
                encode_inline(inline, h);
            }
            markdown::Block::Paragraph(inline) => {
                h.update("P:");
                encode_inline(inline, h);
            }
            markdown::Block::List { start, items } => {
                h.update(format!("L({start:?},{}):", items.len()));
                for item in items {
                    encode_blocks(item, h);
                }
            }
            markdown::Block::Quote(inner) => {
                h.update("Q:");
                encode_blocks(inner, h);
            }
            markdown::Block::Code(code) => {
                h.update(format!("C:{}:", code.len()));
                h.update(code.as_bytes());
                h.update(";");
            }
            markdown::Block::Rule => h.update("R;"),
            markdown::Block::Table { head, rows, widths } => {
                h.update(format!("T({},{},", head.len(), rows.len()));
                for w in widths {
                    h.update(format!("{:.2},", w));
                }
                h.update("):");
                for cell in head {
                    encode_inline(cell, h);
                }
                for row in rows {
                    h.update("|");
                    for cell in row {
                        encode_inline(cell, h);
                    }
                }
            }
        }
    }
}

fn make_stored(
    client: Client,
    earlier: Vec<Entry>,
    page: StoredConversation,
    read_through: u64,
) -> Stored {
    let mut stored = Stored::new(client, Kind::Document);
    stored.supported = Some(true);
    stored.divider = Some(read_through);
    stored.earlier = earlier;
    stored.receive(page);
    stored
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_load3_conversation_poll_and_render() {
    let dir = tempfile::tempdir().unwrap();
    let server =
        PrivateProfileServer::start(dir.path(), |_, _| (404, "application/json", b"{}".to_vec()));
    let identity = server.connection.identity().clone();
    let client = Client::new(
        server.connection.clone(),
        &identity,
        Kind::Document,
        "d0000000000000000000000000000001".into(),
    )
    .unwrap();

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
        let mut requested = VecDeque::new();
        requested.push_back(format!("c0{:030x}", 1));

        // 1a. Unchanged poll through real Stored::receive + Stored::settle + drawn() comparison.
        {
            let mut stored = make_stored(
                client.clone(),
                earlier.clone(),
                page.clone(),
                n_entries as u64,
            );
            let mut samples = Vec::with_capacity(runs);
            let mut change_flags = String::new();
            for iter in 0..(warmups + runs) {
                let mut incoming: Vec<StoredConversation> = (0..20).map(|_| page.clone()).collect();
                let started = Instant::now();
                let t0 = Instant::now();
                for next_page in incoming.drain(..) {
                    let before = stored_drawn(&stored);
                    let returned: Vec<u64> = next_page.entries.iter().map(|e| e.id).collect();
                    stored.receive(next_page);
                    stored.settle(started, &returned);
                    let changed = black_box(stored_drawn(&stored) != before);
                    assert!(!changed, "unchanged poll must not signal redraw");
                    if iter == 0 {
                        change_flags.push(if changed { '1' } else { '0' });
                    }
                }
                let ms = t0.elapsed().as_secs_f64() * 1000.0 / 20.0;
                if iter >= warmups {
                    samples.push(ms);
                }
            }
            let wanted = stored_wanted_images(&stored, &requested);
            let state_sha = hash_stored_state(&stored, &wanted, &change_flags);
            emit_report(
                &format!("perf_r2_load3_conversation_poll_and_render/poll_unchanged_{n_entries}"),
                warmups,
                &samples,
                json!({
                    "entries": n_entries,
                    "attachments": n_attachments,
                    "changed_polls": 0,
                    "sha256": state_sha,
                }),
            );
        }

        // 1b. Changed poll through real Stored::receive + Stored::settle + drawn() comparison.
        {
            let mut alt_page = page.clone();
            alt_page.unread = 1;
            if let Some(last) = alt_page.entries.last_mut()
                && let Body::Message { text, .. } = &mut last.body
            {
                text.push_str(" [updated]");
            }
            let mut stored = make_stored(
                client.clone(),
                earlier.clone(),
                page.clone(),
                n_entries as u64,
            );
            let mut samples = Vec::with_capacity(runs);
            let mut change_flags = String::new();
            let mut changed_count = 0usize;
            for iter in 0..(warmups + runs) {
                let mut incoming: Vec<StoredConversation> = (0..20usize)
                    .map(|s| {
                        if s.is_multiple_of(2) {
                            alt_page.clone()
                        } else {
                            page.clone()
                        }
                    })
                    .collect();
                let started = Instant::now();
                let t0 = Instant::now();
                let mut iter_changed = 0usize;
                for next_page in incoming.drain(..) {
                    let before = stored_drawn(&stored);
                    let returned: Vec<u64> = next_page.entries.iter().map(|e| e.id).collect();
                    stored.receive(next_page);
                    stored.settle(started, &returned);
                    let changed = black_box(stored_drawn(&stored) != before);
                    assert!(changed, "changed poll must signal redraw");
                    iter_changed += 1;
                    if iter == 0 {
                        change_flags.push(if changed { '1' } else { '0' });
                    }
                }
                let ms = t0.elapsed().as_secs_f64() * 1000.0 / 20.0;
                changed_count = iter_changed;
                if iter >= warmups {
                    samples.push(ms);
                }
            }
            let wanted = stored_wanted_images(&stored, &requested);
            let state_sha = hash_stored_state(&stored, &wanted, &change_flags);
            emit_report(
                &format!("perf_r2_load3_conversation_poll_and_render/poll_changed_{n_entries}"),
                warmups,
                &samples,
                json!({
                    "entries": n_entries,
                    "attachments": n_attachments,
                    "changed_polls": changed_count,
                    "sha256": state_sha,
                }),
            );
        }

        // 2. Markdown parsing across all loaded entries (`markdown::authored`) with full AST/link digest.
        let mut md_samples = Vec::with_capacity(runs);
        let mut blocks_total = 0usize;
        let mut md_sha = String::new();
        for iter in 0..(warmups + runs) {
            let t0 = Instant::now();
            let mut blocks = 0usize;
            for entry in earlier.iter().chain(&page.entries) {
                if let Body::Message { text, .. } = &entry.body {
                    let doc = markdown::authored(text);
                    blocks += black_box(doc.len());
                }
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            blocks_total = blocks;
            if iter == 0 {
                let mut h = Sha256::new();
                for entry in earlier.iter().chain(&page.entries) {
                    if let Body::Message { text, .. } = &entry.body {
                        let doc = markdown::authored(text);
                        encode_blocks(&doc, &mut h);
                    }
                }
                let digest = h.finalize();
                let mut hex = String::with_capacity(64);
                for b in digest {
                    let _ = write!(hex, "{b:02x}");
                }
                md_sha = hex;
            }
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

        // 3. 49x thumbnail selection over actual `Stored` state via `stored_wanted_images` / `kept_images`.
        let stored = make_stored(client.clone(), earlier, page, n_entries as u64);
        let mut wanted_samples = Vec::with_capacity(runs);
        let mut kept_len = 0usize;
        let mut kept_digest = String::new();
        for iter in 0..(warmups + runs) {
            let t0 = Instant::now();
            let mut last_kept = Vec::new();
            for _ in 0..49 {
                last_kept = black_box(stored_wanted_images(&stored, &requested));
                kept_len = last_kept.len();
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            if iter == 0 {
                kept_digest = sha256_hex(last_kept.join(",").as_bytes());
            }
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

fn make_tinted_gradient_rgb(width: u32, height: u32, red_dominant: bool) -> image::DynamicImage {
    let buf = image::RgbImage::from_fn(width, height, |x, y| {
        let a = ((x * 255 / width.max(1)) ^ (y & 0x3f)) as u8;
        let b = ((y * 255 / height.max(1)) ^ (x & 0x3f)) as u8;
        let c = (((x + y) * 127 / (width + height).max(1)) + 32) as u8;
        if red_dominant {
            image::Rgb([a.saturating_add(64), b / 2, c / 3])
        } else {
            image::Rgb([c / 3, b / 2, a.saturating_add(64)])
        }
    });
    image::DynamicImage::ImageRgb8(buf)
}

fn make_asymmetric_rgb(width: u32, height: u32) -> image::DynamicImage {
    // Distinct top-left marker quadrant + directional gradient so any rotation
    // or flip error alters the decoded pixel bytes unambiguously.
    let buf = image::RgbImage::from_fn(width, height, |x, y| {
        if x < width / 4 && y < height / 4 {
            image::Rgb([240, 20, 40])
        } else {
            image::Rgb([
                (x * 255 / width.max(1)) as u8,
                (y * 255 / height.max(1)) as u8,
                ((x ^ y) & 0xff) as u8,
            ])
        }
    });
    image::DynamicImage::ImageRgb8(buf)
}

fn encode_image(img: &image::DynamicImage, format: image::ImageFormat) -> Vec<u8> {
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), format).unwrap();
    out
}

/// Insert a minimal valid EXIF APP1 segment with Orientation = 6 (Rotate90 CW)
/// immediately after the JPEG SOI marker (`0xFF 0xD8`).
fn inject_exif_rotate90(jpeg: &[u8]) -> Vec<u8> {
    assert!(jpeg.len() >= 2 && jpeg[0] == 0xFF && jpeg[1] == 0xD8);
    #[rustfmt::skip]
    let app1: [u8; 36] = [
        0xFF, 0xE1, // APP1 marker
        0x00, 0x22, // length = 34 bytes (including these 2 bytes)
        b'E', b'x', b'i', b'f', 0x00, 0x00,
        b'M', b'M', // big-endian TIFF
        0x00, 0x2A, // TIFF magic 42
        0x00, 0x00, 0x00, 0x08, // IFD0 offset = 8
        0x00, 0x01, // 1 directory entry
        0x01, 0x12, // Tag: Orientation (0x0112)
        0x00, 0x03, // Type: SHORT (3)
        0x00, 0x00, 0x00, 0x01, // Count: 1
        0x00, 0x06, 0x00, 0x00, // Value: 6 (Rotate90 CW)
        0x00, 0x00, 0x00, 0x00, // Next IFD offset: 0
    ];
    let mut out = Vec::with_capacity(jpeg.len() + app1.len());
    out.extend_from_slice(&jpeg[..2]);
    out.extend_from_slice(&app1);
    out.extend_from_slice(&jpeg[2..]);
    out
}

fn hash_render_image(h: &mut Sha256, label: &str, img: &gpui::RenderImage) {
    let sz = img.size(0);
    let bytes = img.as_bytes(0).expect("decoded BGRA frame bytes");
    assert_eq!(
        bytes.len(),
        (sz.width.0 as usize) * (sz.height.0 as usize) * 4,
        "BGRA frame byte length must match dimensions for {label}"
    );
    h.update(format!(
        "{label}:{}x{}:{}:",
        sz.width.0,
        sz.height.0,
        bytes.len()
    ));
    h.update(bytes);
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_load3_images() {
    let png_red = Arc::new(encode_image(
        &make_tinted_gradient_rgb(1024, 768, true),
        image::ImageFormat::Png,
    ));
    let png_blue = Arc::new(encode_image(
        &make_tinted_gradient_rgb(1024, 768, false),
        image::ImageFormat::Png,
    ));
    let jpeg_4096 = Arc::new(encode_image(
        &make_tinted_gradient_rgb(4096, 3072, true),
        image::ImageFormat::Jpeg,
    ));
    let jpeg_orient = Arc::new(inject_exif_rotate90(&encode_image(
        &make_asymmetric_rgb(600, 400),
        image::ImageFormat::Jpeg,
    )));
    let tiff_1024 = encode_image(
        &make_tinted_gradient_rgb(1024, 768, true),
        image::ImageFormat::Tiff,
    );

    // Sanity-check orientation and distinct same-dimension color fixtures outside timing.
    {
        let r = images::still(&png_red, images::THUMBNAIL).expect("red thumb");
        let b = images::still(&png_blue, images::THUMBNAIL).expect("blue thumb");
        assert_eq!(r.size(0), b.size(0));
        assert_ne!(
            r.as_bytes(0).unwrap(),
            b.as_bytes(0).unwrap(),
            "distinct-color same-size fixtures must produce distinct BGRA pixels"
        );
        let o_full = images::still(&jpeg_orient, images::FULL).expect("oriented full");
        assert_eq!(
            (o_full.size(0).width.0, o_full.size(0).height.0),
            (400, 600),
            "EXIF Orientation=6 must rotate 600x400 to 400x600"
        );
        let o_thumb = images::still(&jpeg_orient, images::THUMBNAIL).expect("oriented thumb");
        assert!(
            o_thumb.size(0).height.0 == images::THUMBNAIL as i32
                && o_thumb.size(0).width.0 < o_thumb.size(0).height.0,
            "oriented thumbnail must preserve portrait aspect after Rotate90, got {:?}",
            o_thumb.size(0)
        );
    }

    let dir = tempfile::tempdir().unwrap();
    let red_ref = Arc::clone(&png_red);
    let blue_ref = Arc::clone(&png_blue);
    let jpg_ref = Arc::clone(&jpeg_4096);
    let orient_ref = Arc::clone(&jpeg_orient);
    let server = PrivateProfileServer::start(dir.path(), move |method, target| {
        if method == "GET" && target.contains("/attachments/png-red-") {
            (200, "image/png", (*red_ref).clone())
        } else if method == "GET" && target.contains("/attachments/png-blue-") {
            (200, "image/png", (*blue_ref).clone())
        } else if method == "GET" && target.contains("/attachments/jpg-4096-") {
            (200, "image/jpeg", (*jpg_ref).clone())
        } else if method == "GET" && target.contains("/attachments/jpg-orient-") {
            (200, "image/jpeg", (*orient_ref).clone())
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

    // 1. 48 thumbnail fetches + decodes cycling across red PNG, blue PNG, 4096 JPEG, and EXIF-rotated JPEG.
    let warmups = 1;
    let runs = 3;
    let mut thumb_samples = Vec::with_capacity(runs);
    let mut decoded_ok = 0usize;
    let mut thumb_pixels_sha = String::new();
    for iter in 0..(warmups + runs) {
        let mut h = Sha256::new();
        let t0 = Instant::now();
        let mut count = 0usize;
        for i in 0usize..48 {
            let (id, want_dims) = match i % 4 {
                0 => (format!("png-red-{i:02}"), (256, 192)),
                1 => (format!("png-blue-{i:02}"), (256, 192)),
                2 => (format!("jpg-4096-{i:02}"), (256, 192)),
                _ => (format!("jpg-orient-{i:02}"), (171, 256)),
            };
            let bytes = client.image(&id).unwrap();
            let thumb = images::still(&bytes, images::THUMBNAIL).expect("thumbnail decode");
            let sz = thumb.size(0);
            assert_eq!(
                (sz.width.0, sz.height.0),
                want_dims,
                "unexpected thumbnail dimensions for {id}"
            );
            if iter == 0 {
                hash_render_image(&mut h, &id, &thumb);
            }
            count += 1;
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        if iter == 0 {
            let digest = h.finalize();
            let mut hex = String::with_capacity(64);
            for b in digest {
                let _ = write!(hex, "{b:02x}");
            }
            thumb_pixels_sha = hex;
        }
        decoded_ok = count;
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
            "png_red_bytes": png_red.len(),
            "png_blue_bytes": png_blue.len(),
            "jpeg_4096_bytes": jpeg_4096.len(),
            "jpeg_orient_bytes": jpeg_orient.len(),
            "sha256": thumb_pixels_sha,
        }),
    );

    // 2. Clipboard non-PNG (TIFF) -> PNG -> thumbnail load(), verifying both PNG bytes and decoded BGRA pixels.
    let mut clip_samples = Vec::with_capacity(5);
    let mut png_out_bytes = 0usize;
    let mut clip_sha = String::new();
    for iter in 0..6 {
        let input = tiff_1024.clone();
        let t0 = Instant::now();
        let picked = images::load(images::Source::Bytes(input)).unwrap();
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(picked.media_type, "image/png");
        let sz = picked.thumbnail.size(0);
        assert_eq!((sz.width.0, sz.height.0), (256, 192));
        png_out_bytes = picked.bytes.len();
        if iter == 0 {
            let mut h = Sha256::new();
            h.update(&*picked.bytes);
            hash_render_image(&mut h, "tiff-thumb", &picked.thumbnail);
            let digest = h.finalize();
            let mut hex = String::with_capacity(64);
            for b in digest {
                let _ = write!(hex, "{b:02x}");
            }
            clip_sha = hex;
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

    // 3. 12 full-window FULL=3840 decodes across all 4 fixtures, hashing actual BGRA pixels.
    let mut full_samples = Vec::with_capacity(3);
    let mut full_sha = String::new();
    for iter in 0..4 {
        let mut h = Sha256::new();
        let t0 = Instant::now();
        for i in 0usize..12 {
            let (label, bytes, want_dims): (&str, &[u8], (i32, i32)) = match i % 4 {
                0 => ("png-red", &png_red, (1024, 768)),
                1 => ("png-blue", &png_blue, (1024, 768)),
                2 => ("jpg-4096", &jpeg_4096, (3840, 2880)),
                _ => ("jpg-orient", &jpeg_orient, (400, 600)),
            };
            let full = images::still(bytes, images::FULL).expect("full decode");
            let sz = full.size(0);
            assert_eq!(
                (sz.width.0, sz.height.0),
                want_dims,
                "unexpected full-window dimensions for {label}"
            );
            if iter == 0 {
                hash_render_image(&mut h, &format!("{i}:{label}"), &full);
            }
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        if iter == 0 {
            let digest = h.finalize();
            let mut hex = String::with_capacity(64);
            for b in digest {
                let _ = write!(hex, "{b:02x}");
            }
            full_sha = hex;
        }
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
