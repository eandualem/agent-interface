//! `document`: a large, self-contained HTML Document for the stress test
//! (`BENCHMARKING.md`): long tables, highlighted code blocks, multilingual
//! prose and inline PNG images as `data:` URIs, filled to an exact size.
//!
//! The HTML is a function of the seed and the size. Its default size is just
//! under the 4 MiB of UTF-8 HTML, inline assets included, that the app
//! accepts for a local artifact (`HTML_LIMIT` in the app's artifacts; served
//! Documents accept up to 32 MiB via `DOCUMENT_HTML_LIMIT` in the roster
//! crate).

use std::fmt::Write as _;
use std::fs;

use base64::Engine as _;

use crate::options::Options;
use crate::payload::{self, Rng};

/// The stress fixture's 4 MiB ceiling per local artifact Document (matching
/// `HTML_LIMIT` for local artifacts).
pub const LIMIT: usize = 4 * 1024 * 1024;
/// The 32 MiB ceiling for served Documents (matching `DOCUMENT_HTML_LIMIT`
/// in the roster crate).
pub const SERVED_LIMIT: usize = 32 * 1024 * 1024;
/// The size written without `--bytes`.
pub const DEFAULT_BYTES: usize = LIMIT - 1024;
/// Default target size for each tagged JSON block when `--json-blocks > 0`.
pub const DEFAULT_JSON_BYTES: usize = 65_536;

/// Extra Document content options beyond the default prose/table/code/image mix.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Spec {
    /// Number of `<pre data-backbone-json="1">` blocks to embed.
    pub json_blocks: usize,
    /// Target byte size per tagged JSON block.
    pub json_bytes: usize,
    /// Emit images inside `<div>` instead of `<figure>` (tokenizer control).
    pub plain_images: bool,
}

const TAIL: &str = "</main>\n</body>\n</html>\n";

/// Tells an observation build of the app when the page has loaded and drawn:
/// after the load event and two animation frames, it posts `observe-ready`
/// to the app. Ordinary builds ignore the message.
const READY: &str = "<script>addEventListener('load',()=>requestAnimationFrame(()=>\
requestAnimationFrame(()=>{if(window.ipc)window.ipc.postMessage('observe-ready')})))</script>\n";

/// `document`: writes a Document of `--bytes` bytes from `--seed` to `--out`.
pub fn run(options: &Options) -> Result<(), String> {
    let out = options.required("out")?;
    let bytes = options.get("bytes", DEFAULT_BYTES)?;
    if bytes > SERVED_LIMIT {
        return Err(format!(
            "--bytes: at most the served Document limit, {SERVED_LIMIT}"
        ));
    }
    let spec = Spec {
        json_blocks: options.get("json-blocks", 0)?,
        json_bytes: options.get("json-bytes", DEFAULT_JSON_BYTES)?,
        plain_images: options.flag("plain-images")?,
    };
    let html = generate_with(options.get("seed", 1)?, bytes, spec)?;
    fs::write(out, html).map_err(|error| format!("{out}: {error}"))
}

/// Returns a Document of exactly `bytes` bytes generated from `seed`.
#[cfg(test)]
pub fn generate(seed: u64, bytes: usize) -> Result<String, String> {
    generate_with(seed, bytes, Spec::default())
}

/// Returns a Document of exactly `bytes` bytes generated from `seed` and `spec`.
pub fn generate_with(seed: u64, bytes: usize, spec: Spec) -> Result<String, String> {
    let mut html = String::with_capacity(bytes);
    let _ = write!(
        html,
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>Stress document {seed}</title>\n<style>\n\
         body{{font:15px/1.5 system-ui,sans-serif;margin:0;padding:24px;color:#1d1d1f;background:#fff}}\n\
         @media (prefers-color-scheme:dark){{body{{color:#e8e8ea;background:#18181b}}}}\n\
         table{{border-collapse:collapse;margin:16px 0;font-variant-numeric:tabular-nums}}\n\
         th,td{{border:1px solid #8884;padding:2px 8px;text-align:left}}\n\
         pre{{background:#8881;padding:12px;overflow:auto}}\n\
         .k{{color:#a626a4}}.s{{color:#50a14f}}.n{{color:#986801}}.c{{color:#a0a1a7;font-style:italic}}\n\
         .ok{{color:#2e7d32}}.fail{{color:#c62828}}\n\
         figure{{margin:16px 0}}img{{image-rendering:pixelated;width:256px}}\n\
         </style>\n{READY}</head>\n<body>\n<main>\n<h1>Stress document {seed}</h1>\n"
    );
    let least = html.len() + TAIL.len();
    if bytes < least {
        return Err(format!("--bytes: a Document needs at least {least} bytes"));
    }
    let mut rng = Rng(seed);
    let target_json = spec.json_bytes.max(512);
    for index in 0..spec.json_blocks {
        let budget = bytes - TAIL.len() - html.len();
        let block = json_block(&mut rng, index, target_json, budget);
        if block.is_empty() {
            break;
        }
        html.push_str(&block);
    }
    let mut section = 0;
    let mut unchanged = 0;
    // Sections in turn, each cut to what still fits, until none adds any.
    while unchanged < 4 {
        let budget = bytes - TAIL.len() - html.len();
        let piece = match section % 4 {
            0 => prose(&mut rng, section, budget),
            1 => table(&mut rng, section, budget),
            2 => code(&mut rng, section, budget),
            _ => image(&mut rng, section, budget, spec.plain_images),
        };
        unchanged = if piece.is_empty() { unchanged + 1 } else { 0 };
        html.push_str(&piece);
        section += 1;
    }
    let padding = bytes - TAIL.len() - html.len();
    html.extend(std::iter::repeat_n(' ', padding));
    html.push_str(TAIL);
    debug_assert_eq!(html.len(), bytes);
    Ok(html)
}

/// One deterministic `<pre data-backbone-json="1">` block with flat and nested
/// containers, duplicate keys, literal escapes and arbitrary-precision numbers.
fn json_block(rng: &mut Rng, index: usize, target_bytes: usize, budget: usize) -> String {
    let head = format!(
        "<h2>JSON payload {index}</h2>\n<pre data-backbone-json=\"1\">\
         {{\"block\":{index},\"dup\":1,\"dup\":2,\
         \"escapes\":\"line\\n\\\"quoted\\\"\\u003cscript\\u003e\\\\slash\",\
         \"big_int\":90071992547409931234567890,\"big_exp\":1.234567890123456789e+42,\
         \"nested\":{{\"a\":{{\"b\":[true,false,null,{{\"k\":\"v&amp;&lt;1&gt;\"}}]}}}},\
         \"records\":["
    );
    let foot = "]}\n</pre>\n";
    let cap = target_bytes.min(budget);
    if head.len() + foot.len() > cap {
        return String::new();
    }
    let mut out = String::with_capacity(cap);
    out.push_str(&head);
    let mut record = 0usize;
    loop {
        let word = text(rng, payload::push_word);
        let entry = format!(
            "{}{{\"id\":{record},\"name\":\"{word}\",\"dup\":\"a\",\"dup\":\"b\",\
             \"ok\":{},\"score\":{}.{:06},\"tags\":[\"{}\",\"{}\"],\
             \"meta\":{{\"nested\":[{},{},null],\"note\":\"esc\\t\\\\{}\"}}}}",
            if record > 0 { "," } else { "" },
            if rng.chance(70) { "true" } else { "false" },
            rng.below(10_000),
            rng.below(1_000_000),
            text(rng, payload::push_word),
            text(rng, payload::push_word),
            rng.below(100_000),
            rng.below(100_000),
            text(rng, payload::push_word),
        );
        if out.len() + entry.len() + foot.len() > cap {
            break;
        }
        out.push_str(&entry);
        record += 1;
    }
    out.push_str(foot);
    out
}

/// Joins `head`, as many items from `item` as fit in `budget` with `foot`,
/// and `foot`; or nothing, if not even one item fits.
fn fill(
    rng: &mut Rng,
    head: String,
    foot: &str,
    count: usize,
    budget: usize,
    mut item: impl FnMut(&mut Rng, usize) -> String,
) -> String {
    let mut out = head;
    let mut items = 0;
    for index in 0..count {
        let next = item(rng, index);
        if out.len() + next.len() + foot.len() > budget {
            break;
        }
        out.push_str(&next);
        items += 1;
    }
    if items == 0 {
        return String::new();
    }
    out.push_str(foot);
    out
}

fn text(rng: &mut Rng, push: fn(&mut Rng, &mut Vec<u8>) -> usize) -> String {
    let mut bytes = Vec::new();
    push(rng, &mut bytes);
    String::from_utf8(bytes).expect("generated text is UTF-8")
}

fn words(rng: &mut Rng, count: usize) -> String {
    let mut out = String::new();
    for index in 0..count {
        if index > 0 {
            out.push(' ');
        }
        // Mostly words, with wide, combining and emoji text among them.
        if rng.chance(85) {
            out.push_str(&text(rng, payload::push_word));
        } else {
            out.push_str(&text(rng, payload::push_unicode_segment));
        }
    }
    out
}

fn prose(rng: &mut Rng, section: usize, budget: usize) -> String {
    let head = format!("<h2>Section {section}: {}</h2>\n", words(rng, 4));
    let count = rng.range(3, 8);
    fill(rng, head, "", count, budget, |rng, _| {
        let count = rng.range(40, 160);
        format!("<p>{}</p>\n", words(rng, count))
    })
}

fn table(rng: &mut Rng, section: usize, budget: usize) -> String {
    let head = format!(
        "<h2>Table {section}</h2>\n<table>\n<thead><tr><th>#</th><th>Name</th>\
         <th>Description</th><th>Count</th><th>Ratio</th><th>Status</th></tr></thead>\n<tbody>\n"
    );
    let count = rng.range(200, 600);
    fill(
        rng,
        head,
        "</tbody>\n</table>\n",
        count,
        budget,
        |rng, index| {
            let name = text(rng, payload::push_word);
            let count = rng.range(3, 10);
            let description = words(rng, count);
            let (class, status) = if rng.chance(90) {
                ("ok", "passed")
            } else {
                ("fail", "failed")
            };
            format!(
                "<tr><td>{}</td><td>{name}</td><td>{description}</td><td>{}</td>\
             <td>{}.{:03}</td><td class=\"{class}\">{status}</td></tr>\n",
                index + 1,
                rng.below(1_000_000),
                rng.below(100),
                rng.below(1_000),
            )
        },
    )
}

const KEYWORDS: &[&str] = &[
    "fn", "let", "mut", "match", "if", "else", "return", "pub", "impl", "use", "for", "while",
];

fn code(rng: &mut Rng, section: usize, budget: usize) -> String {
    let head = format!("<h2>Listing {section}</h2>\n<pre><code>");
    let count = rng.range(100, 300);
    fill(rng, head, "</code></pre>\n", count, budget, |rng, _| {
        let mut line = " ".repeat(4 * rng.below(4));
        for index in 0..rng.range(2, 10) {
            if index > 0 {
                line.push(' ');
            }
            match rng.below(8) {
                0 | 1 => {
                    let _ = write!(line, "<span class=\"k\">{}</span>", rng.pick(KEYWORDS));
                }
                2 => {
                    let word = text(rng, payload::push_word);
                    let _ = write!(line, "<span class=\"s\">&quot;{word}&quot;</span>");
                }
                3 => {
                    let _ = write!(line, "<span class=\"n\">{}</span>", rng.below(65_536));
                }
                4 => line.push_str(rng.pick(&["&lt;", "&gt;", "&amp;", "=&gt;", "-&gt;", "::"])),
                _ => line.push_str(&text(rng, payload::push_word)),
            }
        }
        if rng.chance(15) {
            let count = rng.range(2, 8);
            let _ = write!(line, " <span class=\"c\">// {}</span>", words(rng, count));
        }
        line.push('\n');
        line
    })
}

fn image(rng: &mut Rng, section: usize, budget: usize, plain: bool) -> String {
    let side = rng.range(64, 160);
    let encoded = base64::engine::general_purpose::STANDARD.encode(png(rng, side, side));
    let figure = if plain {
        format!(
            "<div class=\"img-wrap\"><img alt=\"Figure {section}\" width=\"{side}\" height=\"{side}\" \
             src=\"data:image/png;base64,{encoded}\"><p>Figure {section}: \
             {side} by {side} pixels</p></div>\n"
        )
    } else {
        format!(
            "<figure><img alt=\"Figure {section}\" width=\"{side}\" height=\"{side}\" \
             src=\"data:image/png;base64,{encoded}\"><figcaption>Figure {section}: \
             {side} by {side} pixels</figcaption></figure>\n"
        )
    };
    if figure.len() > budget {
        return String::new();
    }
    figure
}

/// An RGB PNG of `width` by `height` pixels: colour gradients with noise,
/// in stored (uncompressed) deflate blocks so it needs no compressor.
pub fn png(rng: &mut Rng, width: usize, height: usize) -> Vec<u8> {
    let base = [rng.below(256), rng.below(256), rng.below(256)];
    let mut raw = Vec::with_capacity((3 * width + 1) * height);
    for y in 0..height {
        // Filter type 0: the row as it is.
        raw.push(0);
        for x in 0..width {
            for (channel, &start) in base.iter().enumerate() {
                let gradient = [x * 255 / width, y * 255 / height, (x + y) * 127 / width];
                raw.push(((start + gradient[channel] + rng.below(48)) % 256) as u8);
            }
        }
    }
    let mut zlib = vec![0x78, 0x01];
    let mut blocks = raw.chunks(65_535).peekable();
    while let Some(block) = blocks.next() {
        zlib.push(u8::from(blocks.peek().is_none()));
        let len = block.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
    let mut header = Vec::new();
    header.extend_from_slice(&(width as u32).to_be_bytes());
    header.extend_from_slice(&(height as u32).to_be_bytes());
    // 8-bit RGB, deflate, adaptive filtering, no interlacing.
    header.extend_from_slice(&[8, 2, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    for (kind, data) in [
        (b"IHDR", header.as_slice()),
        (b"IDAT", zlib.as_slice()),
        (b"IEND", &[]),
    ] {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        out.extend_from_slice(&crc32(&[kind.as_slice(), data]).to_be_bytes());
    }
    out
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    (b << 16) | a
}

fn crc32(parts: &[&[u8]]) -> u32 {
    let mut crc = !0u32;
    for &byte in parts.iter().flat_map(|part| part.iter()) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_document_is_just_under_the_limit() {
        let html = generate(1, DEFAULT_BYTES).unwrap();
        assert_eq!(html.len(), DEFAULT_BYTES);
        assert!(html.len() <= LIMIT);
        assert!(html.matches("<table>").count() >= 5);
        assert!(html.matches("<pre><code>").count() >= 5);
        assert!(html.matches("data:image/png;base64,").count() >= 5);
        // Content fills it, not padding.
        assert!(!html.contains(&" ".repeat(1024)));
        assert!(html.ends_with(TAIL));
        assert!(html.contains("postMessage('observe-ready')"));
    }

    #[test]
    fn documents_have_the_size_asked_for_and_follow_the_seed() {
        for bytes in [2_000, 50_000, 300_001] {
            assert_eq!(generate(7, bytes).unwrap().len(), bytes);
        }
        assert_eq!(generate(7, 50_000), generate(7, 50_000));
        assert_ne!(generate(7, 50_000), generate(8, 50_000));
        assert!(generate(7, 100).is_err());
    }

    #[test]
    fn png_checksums_match_their_standards() {
        assert_eq!(crc32(&[b"1234", b"56789"]), 0xCBF4_3926);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }

    #[test]
    fn tagged_json_blocks_and_plain_images_match_size_and_parse_as_json() {
        let spec = Spec {
            json_blocks: 3,
            json_bytes: 8_192,
            plain_images: true,
        };
        let html = generate_with(42, 400_000, spec).unwrap();
        assert_eq!(html.len(), 400_000);
        assert!(!html.contains("<figure"));
        assert!(html.contains("data:image/png;base64,"));
        let marker = "<pre data-backbone-json=\"1\">";
        let mut rest = html.as_str();
        let mut blocks = 0;
        while let Some(start) = rest.find(marker) {
            let body = &rest[start + marker.len()..];
            let end = body.find("</pre>").expect("closing pre");
            let unescaped = body[..end]
                .replace("&amp;", "&")
                .replace("&lt;", "<")
                .replace("&gt;", ">");
            let parsed: serde_json::Value = serde_json::from_str(&unescaped).expect("valid json");
            assert_eq!(parsed["block"].as_u64(), Some(blocks as u64));
            assert!(unescaped.contains("\"dup\":1,\"dup\":2"));
            assert!(unescaped.contains("90071992547409931234567890"));
            rest = &body[end + 6..];
            blocks += 1;
        }
        assert_eq!(blocks, 3);
    }
}
