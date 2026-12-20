//! A static disclosure tree for one text-only tagged pre in a Document.
//!
//! Single-pass RFC 8259 scanner + linear patch splice: preserves duplicate
//! keys, literal escape spellings, arbitrary-precision numbers, `MAX_DEPTH`,
//! `SOURCE_LIMIT`, and exact `VIEW_LIMIT` byte accounting in $O(N)$ time.

use std::fmt::Write as _;

use super::{Until, render::escape_limited};

/// Per-block JSON source byte limit (unmeasured legacy per-figure guard).
pub(super) const SOURCE_LIMIT: usize = 1024 * 1024;
/// Per-block rendered HTML byte limit (unmeasured per-figure guard; UI-thread
/// insertion also encodes this HTML as a JSON string literal).
pub(super) const VIEW_LIMIT: usize = 8 * 1024 * 1024;
/// Maximum JSON nesting depth (unmeasured per-figure recursion guard).
const MAX_DEPTH: usize = 64;

/// Why rendering a tagged JSON block did not produce HTML.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RenderError {
    /// Leave the authored `<pre>` untouched (invalid JSON, depth > 64, or cancelled).
    Invalid,
    /// Per-figure deadline elapsed without cancellation.
    TimedOut,
    /// Rendered view HTML exceeded the per-figure byte limit.
    ViewLimit,
}

pub(super) fn render(text: &str, limit: usize, until: &Until) -> Result<String, RenderError> {
    if until.is_cancelled() {
        return Err(RenderError::Invalid);
    }
    if until.passed() {
        return Err(RenderError::TimedOut);
    }
    if limit == 0 {
        return Err(RenderError::ViewLimit);
    }
    if text.len() > SOURCE_LIMIT {
        return Err(RenderError::Invalid);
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
        return Err(RenderError::Invalid);
    }
    parser.push("</div>")?;
    if until.is_cancelled() {
        return Err(RenderError::Invalid);
    }
    if until.passed() {
        return Err(RenderError::TimedOut);
    }
    if parser.patches.is_empty() {
        return Ok(parser.html);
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
    Ok(out)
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
    fn push(&mut self, markup: &str) -> Result<(), RenderError> {
        if markup.len() > self.limit - self.effective_len {
            return Err(RenderError::ViewLimit);
        }
        self.html.push_str(markup);
        self.effective_len += markup.len();
        Ok(())
    }

    fn token(&mut self, class: &str, raw: &str) -> Result<(), RenderError> {
        self.push(r#"<span class=""#)?;
        self.push(class)?;
        self.push(r#"">"#)?;
        let before = self.html.len();
        let room = self.limit - self.effective_len;
        if !escape_limited(raw, &mut self.html, before + room) {
            return Err(RenderError::ViewLimit);
        }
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
                        parse_hex4(self.bytes.get(self.pos..)?)?;
                        self.pos += 4;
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

    fn node(&mut self, key: Option<&'a str>, depth: usize) -> Result<(), RenderError> {
        self.nodes += 1;
        if self.nodes & 255 == 0 {
            if self.until.is_cancelled() {
                return Err(RenderError::Invalid);
            }
            if self.until.passed() {
                return Err(RenderError::TimedOut);
            }
        }
        if depth > MAX_DEPTH {
            return Err(RenderError::Invalid);
        }
        let first = *self.bytes.get(self.pos).ok_or(RenderError::Invalid)?;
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
                b'"' => (
                    "ai-json-string",
                    self.scan_string().ok_or(RenderError::Invalid)?,
                ),
                b't' => {
                    if !self.bytes[self.pos..].starts_with(b"true") {
                        return Err(RenderError::Invalid);
                    }
                    let s = &self.text[self.pos..self.pos + 4];
                    self.pos += 4;
                    ("ai-json-bool", s)
                }
                b'f' => {
                    if !self.bytes[self.pos..].starts_with(b"false") {
                        return Err(RenderError::Invalid);
                    }
                    let s = &self.text[self.pos..self.pos + 5];
                    self.pos += 5;
                    ("ai-json-bool", s)
                }
                b'n' => {
                    if !self.bytes[self.pos..].starts_with(b"null") {
                        return Err(RenderError::Invalid);
                    }
                    let s = &self.text[self.pos..self.pos + 4];
                    self.pos += 4;
                    ("ai-json-null", s)
                }
                b'-' | b'0'..=b'9' => (
                    "ai-json-number",
                    self.scan_number().ok_or(RenderError::Invalid)?,
                ),
                _ => return Err(RenderError::Invalid),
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
                    let member_key = self.scan_string().ok_or(RenderError::Invalid)?;
                    self.skip_ws();
                    if *self.bytes.get(self.pos).ok_or(RenderError::Invalid)? != b':' {
                        return Err(RenderError::Invalid);
                    }
                    self.pos += 1;
                    self.skip_ws();
                    self.node(Some(member_key), depth + 1)?;
                } else {
                    self.node(None, depth + 1)?;
                }
                count += 1;
                self.skip_ws();
                match *self.bytes.get(self.pos).ok_or(RenderError::Invalid)? {
                    b',' => {
                        self.pos += 1;
                        self.skip_ws();
                    }
                    b if b == close => {
                        self.pos += 1;
                        break;
                    }
                    _ => return Err(RenderError::Invalid),
                }
            }
        }

        let digits = decimal_len(count);
        if digits > self.limit - self.effective_len {
            return Err(RenderError::ViewLimit);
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
        assert_eq!(
            render(&make_nested(65), VIEW_LIMIT, &later()),
            Err(RenderError::Invalid)
        );

        // Exact limit succeeds; 1 byte tighter fails with ViewLimit.
        let sample = r#"{"a":[1,2,3]}"#;
        let full = render(sample, VIEW_LIMIT, &later()).unwrap();
        assert_eq!(
            render(sample, full.len(), &later()).as_deref(),
            Ok(full.as_str())
        );
        assert_eq!(
            render(sample, full.len() - 1, &later()),
            Err(RenderError::ViewLimit)
        );
    }
}
