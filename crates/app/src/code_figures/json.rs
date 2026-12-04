//! A static disclosure tree for one text-only tagged pre in a Document.
//!
//! Single-pass RFC 8259 scanner + linear patch splice: preserves duplicate
//! keys, literal escape spellings, arbitrary-precision numbers, `MAX_DEPTH`,
//! `SOURCE_LIMIT`, and exact `VIEW_LIMIT` byte accounting in $O(N)$ time.

use std::fmt::Write as _;

use super::{Until, render::escape_limited};

pub(super) const BLOCK_LIMIT: usize = 16;
pub(super) const SOURCE_LIMIT: usize = 1024 * 1024;
pub(super) const VIEW_LIMIT: usize = 8 * 1024 * 1024;
const MAX_DEPTH: usize = 64;

pub(super) fn render(text: &str, limit: usize, until: &Until) -> Option<String> {
    if limit == 0 || until.passed() || text.len() > SOURCE_LIMIT {
        return None;
    }
    let mut parser = Parser {
        text,
        bytes: text.as_bytes(),
        pos: 0,
        html: String::with_capacity(text.len().saturating_mul(2).min(limit)),
        effective_len: 0,
        patches: Vec::new(),
        nodes: 0,
        limit,
        until,
    };
    parser.push(r#"<div class="ai-json" dir="ltr">"#)?;
    parser.skip_ws();
    parser.node(None, 0)?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return None;
    }
    parser.push("</div>")?;
    if until.passed() {
        return None;
    }
    if parser.patches.is_empty() {
        return Some(parser.html);
    }
    let mut out = String::with_capacity(parser.effective_len);
    let mut at = 0usize;
    for (offset, count) in parser.patches {
        out.push_str(&parser.html[at..offset]);
        let _ = write!(out, "{count}");
        at = offset;
    }
    out.push_str(&parser.html[at..]);
    debug_assert_eq!(out.len(), parser.effective_len);
    Some(out)
}

fn decimal_len(mut n: usize) -> usize {
    let mut digits = 1;
    while n >= 10 {
        n /= 10;
        digits += 1;
    }
    digits
}

fn parse_hex4(bytes: &[u8]) -> Option<u16> {
    if bytes.len() < 4 {
        return None;
    }
    let mut value = 0u16;
    for &b in &bytes[..4] {
        let digit = match b {
            b'0'..=b'9' => u16::from(b - b'0'),
            b'a'..=b'f' => u16::from(b - b'a' + 10),
            b'A'..=b'F' => u16::from(b - b'A' + 10),
            _ => return None,
        };
        value = (value << 4) | digit;
    }
    Some(value)
}

struct Parser<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
    html: String,
    /// Effective output length including already-closed containers' member counts,
    /// matching the exact byte budget of in-place count insertion.
    effective_len: usize,
    /// Pre-order `(byte_offset_in_html, member_count)` slots for one linear splice.
    patches: Vec<(usize, usize)>,
    nodes: usize,
    limit: usize,
    until: &'a Until,
}

impl<'a> Parser<'a> {
    #[inline]
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\n' | b'\r' => self.pos += 1,
                _ => break,
            }
        }
    }

    #[inline]
    fn push(&mut self, markup: &str) -> Option<()> {
        if markup.len() > self.limit - self.effective_len {
            return None;
        }
        self.html.push_str(markup);
        self.effective_len += markup.len();
        Some(())
    }

    fn token(&mut self, class: &str, raw: &str) -> Option<()> {
        self.push(r#"<span class=""#)?;
        self.push(class)?;
        self.push(r#"">"#)?;
        let before = self.html.len();
        let room = self.limit - self.effective_len;
        escape_limited(raw, &mut self.html, before + room).then_some(())?;
        self.effective_len += self.html.len() - before;
        self.push("</span>")
    }

    fn scan_string(&mut self) -> Option<&'a str> {
        let start = self.pos;
        if *self.bytes.get(self.pos)? != b'"' {
            return None;
        }
        self.pos += 1;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Some(&self.text[start..self.pos]);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self.bytes.get(self.pos)?;
                match esc {
                    b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {
                        self.pos += 1;
                    }
                    b'u' => {
                        self.pos += 1;
                        let code = parse_hex4(self.bytes.get(self.pos..)?)?;
                        self.pos += 4;
                        if (0xD800..=0xDBFF).contains(&code) {
                            // High surrogate must be followed immediately by a low surrogate.
                            if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                return None;
                            }
                            self.pos += 2;
                            let low = parse_hex4(self.bytes.get(self.pos..)?)?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return None;
                            }
                            self.pos += 4;
                        } else if (0xDC00..=0xDFFF).contains(&code) {
                            return None;
                        }
                    }
                    _ => return None,
                }
            } else if b < 0x20 {
                return None;
            } else {
                self.pos += 1;
            }
        }
        None
    }

    fn scan_number(&mut self) -> Option<&'a str> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        match *self.bytes.get(self.pos)? {
            b'0' => self.pos += 1,
            b'1'..=b'9' => {
                self.pos += 1;
                while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                    self.pos += 1;
                }
            }
            _ => return None,
        }
        if self.bytes.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            if !self.bytes.get(self.pos)?.is_ascii_digit() {
                return None;
            }
            self.pos += 1;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !self.bytes.get(self.pos)?.is_ascii_digit() {
                return None;
            }
            self.pos += 1;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        Some(&self.text[start..self.pos])
    }

    fn node(&mut self, key: Option<&'a str>, depth: usize) -> Option<()> {
        self.nodes += 1;
        if (self.nodes & 255 == 0 && self.until.passed()) || depth > MAX_DEPTH {
            return None;
        }
        let first = *self.bytes.get(self.pos)?;
        let container = matches!(first, b'{' | b'[');
        self.push(match (container, depth < 2) {
            (true, true) => "<details open><summary>",
            (true, false) => "<details><summary>",
            (false, _) => "<div>",
        })?;
        if let Some(key) = key {
            self.token("ai-json-key", key)?;
            self.push(": ")?;
        }
        if !container {
            let (class, raw) = match first {
                b'"' => ("ai-json-string", self.scan_string()?),
                b't' => {
                    if !self.bytes[self.pos..].starts_with(b"true") {
                        return None;
                    }
                    let s = &self.text[self.pos..self.pos + 4];
                    self.pos += 4;
                    ("ai-json-bool", s)
                }
                b'f' => {
                    if !self.bytes[self.pos..].starts_with(b"false") {
                        return None;
                    }
                    let s = &self.text[self.pos..self.pos + 5];
                    self.pos += 5;
                    ("ai-json-bool", s)
                }
                b'n' => {
                    if !self.bytes[self.pos..].starts_with(b"null") {
                        return None;
                    }
                    let s = &self.text[self.pos..self.pos + 4];
                    self.pos += 4;
                    ("ai-json-null", s)
                }
                b'-' | b'0'..=b'9' => ("ai-json-number", self.scan_number()?),
                _ => return None,
            };
            self.token(class, raw)?;
            return self.push("</div>");
        }

        let object = first == b'{';
        self.pos += 1;
        self.push(if object { "{" } else { "[" })?;
        let patch_idx = self.patches.len();
        self.patches.push((self.html.len(), 0));
        self.push(if object { "}</summary>" } else { "]</summary>" })?;

        let mut count = 0usize;
        self.skip_ws();
        let close = if object { b'}' } else { b']' };
        if self.bytes.get(self.pos) == Some(&close) {
            self.pos += 1;
        } else {
            loop {
                if object {
                    let member_key = self.scan_string()?;
                    self.skip_ws();
                    if *self.bytes.get(self.pos)? != b':' {
                        return None;
                    }
                    self.pos += 1;
                    self.skip_ws();
                    self.node(Some(member_key), depth + 1)?;
                } else {
                    self.node(None, depth + 1)?;
                }
                count += 1;
                self.skip_ws();
                match *self.bytes.get(self.pos)? {
                    b',' => {
                        self.pos += 1;
                        self.skip_ws();
                    }
                    b if b == close => {
                        self.pos += 1;
                        break;
                    }
                    _ => return None,
                }
            }
        }

        let digits = decimal_len(count);
        if digits > self.limit - self.effective_len {
            return None;
        }
        self.patches[patch_idx].1 = count;
        self.effective_len += digits;
        self.push("</details>")
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn later() -> Until {
        Until::new(Instant::now() + Duration::from_secs(30))
    }

    #[test]
    fn preserves_duplicate_keys_escapes_big_numbers_and_rejects_malformed() {
        let input = r#"{"dup":1,"dup":2,"esc":"a\nb\"c\"\u003c&\u003e\\d\uD83D\uDE00","big":90071992547409931234567890,"empty_obj":{},"empty_arr":[],"nested":[true,false,null,-0.5e+2]}"#;
        let out = render(input, VIEW_LIMIT, &later()).expect("valid JSON");
        assert!(
            out.starts_with(
                r#"<div class="ai-json" dir="ltr"><details open><summary>{7}</summary>"#
            )
        );
        assert!(out.contains(
            r#"<span class="ai-json-key">&quot;dup&quot;</span>: <span class="ai-json-number">1</span>"#
        ));
        assert!(out.contains(
            r#"<span class="ai-json-key">&quot;dup&quot;</span>: <span class="ai-json-number">2</span>"#
        ));
        assert!(out.contains(r#"<span class="ai-json-number">90071992547409931234567890</span>"#));
        assert!(out.contains(r#"\u003c&amp;\u003e\\d\uD83D\uDE00"#));
        assert!(out.contains(r#"<details open><summary><span class="ai-json-key">&quot;empty_obj&quot;</span>: {0}</summary></details>"#));
        assert!(out.contains(r#"<details open><summary><span class="ai-json-key">&quot;empty_arr&quot;</span>: [0]</summary></details>"#));
        assert!(out.contains(
            r#"<details open><summary><span class="ai-json-key">&quot;nested&quot;</span>: [4]</summary>"#
        ));

        for bad in [
            "",
            "{",
            "[1,]",
            r#"{"a":1,}"#,
            "01",
            "-",
            "1.",
            "1e",
            "true false",
            "\"unterminated",
            "\"raw\nnewline\"",
            r#""\uD800""#,
            r#""\uDC00""#,
            r#""\uD800\u0041""#,
            r#""\x41""#,
        ] {
            assert!(
                render(bad, VIEW_LIMIT, &later()).is_none(),
                "must reject {bad:?}"
            );
        }
    }

    #[test]
    fn enforces_max_depth_64_and_exact_limit() {
        let make_nested = |depth: usize| -> String {
            let mut s = String::new();
            for _ in 0..depth {
                s.push('[');
            }
            s.push('0');
            for _ in 0..depth {
                s.push(']');
            }
            s
        };
        let d64 = render(&make_nested(64), VIEW_LIMIT, &later()).expect("depth 64 must render");
        assert!(d64.ends_with("</div>"));
        assert!(render(&make_nested(65), VIEW_LIMIT, &later()).is_none());

        // Exact limit succeeds; 1 byte tighter fails.
        let sample = r#"{"a":[1,2,3]}"#;
        let full = render(sample, VIEW_LIMIT, &later()).unwrap();
        assert_eq!(
            render(sample, full.len(), &later()).as_deref(),
            Some(full.as_str())
        );
        assert!(render(sample, full.len() - 1, &later()).is_none());
    }
}
