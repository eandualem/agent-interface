//! A static disclosure tree for one text-only tagged pre in a Document.

use std::fmt;

use serde::de::{Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::value::RawValue;

use super::{Until, render::escape_limited};

pub(super) const BLOCK_LIMIT: usize = 16;
pub(super) const SOURCE_LIMIT: usize = 1024 * 1024;
pub(super) const VIEW_LIMIT: usize = 8 * 1024 * 1024;
const MAX_DEPTH: usize = 64;

pub(super) fn render(text: &str, limit: usize, until: &Until) -> Option<String> {
    if limit == 0 || until.passed() || text.len() > SOURCE_LIMIT {
        return None;
    }
    let raw: &RawValue = serde_json::from_str(text).ok()?;
    let mut view = View {
        html: String::new(),
        limit,
        until,
    };
    view.push(r#"<div class="ai-json" dir="ltr">"#)?;
    view.node(None, raw, 0)?;
    view.push("</div>")?;
    (!until.passed()).then_some(view.html)
}

struct View<'a> {
    html: String,
    limit: usize,
    until: &'a Until,
}

impl View<'_> {
    fn push(&mut self, markup: &str) -> Option<()> {
        if markup.len() > self.limit - self.html.len() {
            return None;
        }
        self.html.push_str(markup);
        Some(())
    }

    fn token(&mut self, class: &str, raw: &RawValue) -> Option<()> {
        self.push(r#"<span class=""#)?;
        self.push(class)?;
        self.push(r#"">"#)?;
        escape_limited(raw.get(), &mut self.html, self.limit).then_some(())?;
        self.push("</span>")
    }

    fn node(&mut self, key: Option<&RawValue>, raw: &RawValue, depth: usize) -> Option<()> {
        if self.until.passed() || depth > MAX_DEPTH {
            return None;
        }
        let first = raw.get().as_bytes()[0];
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
            let class = match first {
                b'"' => "ai-json-string",
                b't' | b'f' => "ai-json-bool",
                b'n' => "ai-json-null",
                _ => "ai-json-number",
            };
            self.token(class, raw)?;
            return self.push("</div>");
        }

        let object = first == b'{';
        self.push(if object { "{" } else { "[" })?;
        let count_at = self.html.len();
        self.push(if object { "}</summary>" } else { "]</summary>" })?;
        let members = Members {
            view: self,
            depth: depth + 1,
        };
        let mut decoder = serde_json::Deserializer::from_str(raw.get());
        let count = if object {
            decoder.deserialize_map(members)
        } else {
            decoder.deserialize_seq(members)
        }
        .ok()?
        .to_string();
        if count.len() > self.limit - self.html.len() {
            return None;
        }
        self.html.insert_str(count_at, &count);
        self.push("</details>")
    }
}

/// Visit members as authored. Borrowing raw values for keys as well as
/// leaves preserves escape spellings, duplicate keys and arbitrary numbers.
struct Members<'a, 'b> {
    view: &'a mut View<'b>,
    depth: usize,
}

impl<'de> Visitor<'de> for Members<'_, '_> {
    type Value = usize;

    fn expecting(&self, fmt: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt.write_str("an object or array")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<usize, A::Error> {
        let mut count = 0;
        while let Some((key, value)) = map.next_entry::<&RawValue, &RawValue>()? {
            self.view
                .node(Some(key), value, self.depth)
                .ok_or_else(|| A::Error::custom("tree limit reached"))?;
            count += 1;
        }
        Ok(count)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<usize, A::Error> {
        let mut count = 0;
        while let Some(value) = seq.next_element::<&RawValue>()? {
            self.view
                .node(None, value, self.depth)
                .ok_or_else(|| A::Error::custom("tree limit reached"))?;
            count += 1;
        }
        Ok(count)
    }
}
