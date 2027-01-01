//! Lazy static inline views for Git pointers and tagged JSON in Documents, and
//! the places of the published videos they name.
//!
//! Preparation scans a verified Document once off the UI thread (bounded by an
//! 8-second scan deadline) into a page-local table of prevalidated Git pointers
//! and decoded JSON blocks, injecting inert random per-page marker attributes
//! into eligible `<figure>` and `<pre>` start tags. Individual figures are then
//! resolved lazily one at a time on a single serial background worker as they
//! approach the viewport, never exceeding one active Git read at a time.

use std::{
    collections::{HashMap, HashSet},
    mem::size_of,
    ops::Range,
    path::PathBuf,
    sync::{Arc, LazyLock, Mutex},
};

pub use agent_interface_code::Until;

use agent_interface_code::git;
use agent_interface_roster::videos::Record;

mod checkout;
#[cfg(test)]
pub(crate) use agent_interface_code::git::fixtures::repository;
mod json;
mod pointer;
pub(crate) use pointer::tag_start;
mod render;
pub(crate) use render::escape;

use checkout::Checkout;
use pointer::{JsonBody, Names, Pointer};

/// Per-figure rendered HTML byte limit for a single Git figure (unmeasured
/// legacy per-figure guard; UI-thread insertion also JSON-encodes this HTML).
pub const GIT_VIEW_LIMIT: usize = 32 * 1024 * 1024;
/// Maximum figure IDs returned and accepted per renderer poll batch
/// (unmeasured batch bound).
pub const POLL_BATCH_LIMIT: usize = 16;
/// Maximum JSON byte length accepted from a renderer poll reply before parsing:
/// derived from `POLL_BATCH_LIMIT` decimal `usize` IDs (at most 20 digits plus
/// comma each) wrapped in JSON string quotes.
pub const POLL_REPLY_BYTE_LIMIT: usize = POLL_BATCH_LIMIT * 21 + 2;
/// The most memory the session's Git answers may hold (unmeasured cache bound).
/// Commits never change, so answers are kept until the cache is full and then
/// cleared; evicted entries reload cleanly from the local checkout on demand.
const CACHE_LIMIT: usize = 64 * 1024 * 1024;

/// Result of resolving one prevalidated figure or tagged JSON entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rendered {
    /// Static HTML replacing the marked element's inner HTML.
    Html(String),
    /// The card of a video that can be opened. Its first button asks for it
    /// ([`Prepared::opens`]).
    Video { html: String, record: Arc<Record> },
    /// A per-figure resource guard refused rendering; preserve the original
    /// fallback content and show this plain-text note beside the element.
    Refused(String),
    /// Unresolved (no matching checkout, missing commit/path, binary, non-UTF-8,
    /// invalid JSON, depth > 64, or cancelled): leave the element untouched.
    Unchanged,
}

/// Parsed outcome of a renderer poll reply (`poll(token)`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PollReply {
    /// Terminal: the DOM attached and holds zero remaining observable marked
    /// figures (for example all markers were inside `<template>` or settled).
    Done,
    /// The observer is armed and nothing is near. Wait for its notice.
    Empty,
    /// The page is loading or using the layout fallback without an observer.
    Retry,
    /// Validated, deduplicated in-range figure IDs (at most [`POLL_BATCH_LIMIT`]).
    Ids(Vec<usize>),
    /// Malformed, oversized, or out-of-range untrusted reply.
    Invalid,
}

/// A figure's caption as its view shows it, and where the page holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Caption {
    range: Range<usize>,
    html: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Entry {
    Git {
        pointer: Pointer,
        caption: Option<Caption>,
    },
    Video {
        video_id: String,
        caption: Option<Caption>,
    },
    Json {
        text: String,
    },
    JsonTooLarge,
}

/// A scanned Document ready for lazy per-figure rendering.
#[derive(Debug)]
pub struct Prepared {
    /// Inert per-page marker attributes to insert at byte offsets immediately
    /// before the closing `>` of each eligible `<figure>` or `<pre>` start tag,
    /// in ascending byte-offset order.
    markers: Vec<(usize, String)>,
    #[cfg(test)]
    marker_attr: String,
    bridge_name: String,
    token: String,
    entries: Vec<Entry>,
    init_script: Arc<str>,
    poll_script: String,
}

impl Prepared {
    /// Byte offsets and inert marker attribute strings to splice into the
    /// Document's original HTML, in ascending offset order.
    pub fn markers(&self) -> &[(usize, String)] {
        &self.markers
    }

    /// Replace each caption with what `render` makes of its place in the page,
    /// so a view shows it as the page does. `None` keeps it as authored.
    pub fn render_captions(&mut self, mut render: impl FnMut(Range<usize>) -> Option<String>) {
        for entry in &mut self.entries {
            if let Entry::Git {
                caption: Some(caption),
                ..
            }
            | Entry::Video {
                caption: Some(caption),
                ..
            } = entry
                && let Some(html) = render(caption.range.clone())
            {
                caption.html = html;
            }
        }
    }

    /// The ID of the published video that figure `id` names, and its caption
    /// as HTML. The Document makes its card.
    pub fn video(&self, id: usize) -> Option<(&str, Option<&str>)> {
        match self.entries.get(id)? {
            Entry::Video { video_id, caption } => {
                Some((video_id, caption.as_ref().map(|c| c.html.as_str())))
            }
            _ => None,
        }
    }

    /// The figure whose video the page asks for with `word`, as
    /// [`Self::apply_script`]'s button says it. This is no proof that a person
    /// pressed it: nobody has shown that authored code can't say the same.
    pub fn opens(&self, word: &str) -> Option<usize> {
        let (id, token) = word.strip_prefix("open:")?.split_once(':')?;
        id.parse().ok().filter(|_| token == self.token)
    }

    /// What the button of figure `id` says.
    #[cfg(test)]
    pub(crate) fn word(&self, id: usize) -> String {
        format!("open:{id}:{}", self.token)
    }

    #[cfg(test)]
    pub(crate) fn caption(&self, id: usize) -> Option<&str> {
        match self.entries.get(id)? {
            Entry::Git { caption, .. } => caption.as_ref().map(|c| c.html.as_str()),
            _ => None,
        }
    }

    /// Total number of prevalidated figure and JSON entries on the page.
    pub fn count(&self) -> usize {
        self.entries.len()
    }

    /// Function called at document start with the native view's private wake word.
    pub fn init_script(&self) -> Arc<str> {
        Arc::clone(&self.init_script)
    }

    /// Script evaluated via `evaluate_script_with_callback` to poll near-visible
    /// unresolved figure IDs.
    pub fn poll_script(&self) -> &str {
        &self.poll_script
    }

    /// Script evaluated via `evaluate_script_with_callback` to apply `rendered`
    /// to figure `id`, JSON-encoding all dynamic values with no raw interpolation.
    pub fn apply_script(&self, id: usize, rendered: &Rendered) -> String {
        let (kind, payload) = match rendered {
            Rendered::Html(html) => ("html", html.as_str()),
            Rendered::Video { html, .. } => ("video", html.as_str()),
            Rendered::Refused(reason) => ("refused", reason.as_str()),
            Rendered::Unchanged => ("unchanged", ""),
        };
        format!(
            "window[{bridge}]?window[{bridge}].apply({token},{id},{kind},{payload}):false",
            bridge = js_string(&self.bridge_name),
            token = js_string(&self.token),
            id = id,
            kind = js_string(kind),
            payload = js_string(payload),
        )
    }

    #[cfg(test)]
    pub(crate) fn marker_attr(&self) -> &str {
        &self.marker_attr
    }

    #[cfg(test)]
    pub(crate) fn apply_to(&self, html: &str) -> String {
        let splices: Vec<_> = self
            .markers
            .iter()
            .map(|(at, text)| (*at..*at, text.clone()))
            .collect();
        pointer::splice(html, &splices)
    }
}

/// JSON-encode `value` as a safe JavaScript string literal (also escaping
/// U+2028/U+2029 line separators).
pub(crate) fn js_string(value: &str) -> String {
    let json = serde_json::to_string(value).expect("string serializes to JSON");
    if json.contains('\u{2028}') || json.contains('\u{2029}') {
        json.replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029")
    } else {
        json
    }
}

fn build_poll_script(bridge_name: &str, token: &str) -> String {
    format!(
        "window[{bridge}]?window[{bridge}].poll({token}):\"retry\"",
        bridge = js_string(bridge_name),
        token = js_string(token),
    )
}

fn build_init_script(marker_attr: &str, bridge_name: &str, token: &str, count: usize) -> Arc<str> {
    let attr = js_string(marker_attr);
    let bridge = js_string(bridge_name);
    let tok = js_string(token);
    let script = format!(
        r#"((WAKE) => {{
  "use strict";
  const ATTR = {attr};
  const BRIDGE = {bridge};
  const TOKEN = {tok};
  const COUNT = {count};
  const MAX_IDS = {max_ids};
  const MARGIN = 600;

  const applyFn = Reflect.apply;
  const defineProperty = Object.defineProperty;
  const freeze = Object.freeze;
  const getDesc = Object.getOwnPropertyDescriptor;
  const getProto = Object.getPrototypeOf;
  const isInteger = Number.isInteger;
  const charCodeAt = String.prototype.charCodeAt;

  const MapCtor = Map;
  const mapGet = Map.prototype.get;
  const mapSet = Map.prototype.set;
  const mapDelete = Map.prototype.delete;
  const mapHas = Map.prototype.has;
  const mapEntries = Map.prototype.entries;
  const mapSizeGet = (getDesc(Map.prototype, "size") || {{}}).get;

  const SetCtor = Set;
  const setAdd = Set.prototype.add;
  const setDelete = Set.prototype.delete;
  const setHas = Set.prototype.has;
  const setValues = Set.prototype.values;
  const setSize = getDesc(Set.prototype, "size").get;

  const WeakMapCtor = WeakMap;
  const weakGet = WeakMap.prototype.get;
  const weakSet = WeakMap.prototype.set;

  const setIterNext = getProto(applyFn(setValues, new SetCtor(), [])).next;
  const mapIterNext = getProto(applyFn(mapEntries, new MapCtor(), [])).next;

  const qsa = Document.prototype.querySelectorAll;
  const createElement = Document.prototype.createElement;
  const addEventListener = EventTarget.prototype.addEventListener;
  const getAttr = Element.prototype.getAttribute;
  const setAttr = Element.prototype.setAttribute;
  const removeAttr = Element.prototype.removeAttribute;
  const getRect = Element.prototype.getBoundingClientRect;
  const getClientRects = Element.prototype.getClientRects;

  const innerHTMLSet = (getDesc(Element.prototype, "innerHTML") || {{}}).set;
  const isConnectedGet = (getDesc(Node.prototype, "isConnected") || {{}}).get;
  const parentNodeGet = (getDesc(Node.prototype, "parentNode") || {{}}).get;
  const nextSiblingGet = (getDesc(Node.prototype, "nextSibling") || {{}}).get;
  const textContentSet = (getDesc(Node.prototype, "textContent") || {{}}).set;
  const insertBefore = Node.prototype.insertBefore;
  const querySelector = Element.prototype.querySelector;
  const ipc = window.ipc;
  const postMessage = ipc && ipc.postMessage;
  // Wry's ipc wrapper looks up the handler again at send time. Never pass
  // the private word through a property authored code could have replaced.
  const handler = window.webkit?.messageHandlers?.ipc;
  const post = handler?.postMessage;
  const clock = performance.now.bind(performance);
  const later = window.setTimeout.bind(window);
  const readyStateGet =
    (getDesc(Document.prototype, "readyState") || getDesc(document, "readyState") || {{}}).get;
  const scrollingElGet = (getDesc(Document.prototype, "scrollingElement") || {{}}).get;
  const docElGet = (getDesc(Document.prototype, "documentElement") || {{}}).get;
  const scrollHeightGet = (getDesc(Element.prototype, "scrollHeight") || {{}}).get;
  const innerHeightGet =
    (getDesc(window, "innerHeight") || getDesc(Window.prototype, "innerHeight") || {{}}).get;
  const scrollYGet =
    (getDesc(window, "scrollY") || getDesc(Window.prototype, "scrollY") || {{}}).get;
  const scrollTopGet = (getDesc(Element.prototype, "scrollTop") || {{}}).get;
  const scrollByFn =
    typeof window.scrollBy === "function" ? window.scrollBy : Window.prototype.scrollBy;

  const IOCtor = typeof IntersectionObserver === "function" ? IntersectionObserver : null;
  const ioObserve = IOCtor ? IOCtor.prototype.observe : null;
  const ioUnobserve = IOCtor ? IOCtor.prototype.unobserve : null;
  const ioTargetGet =
    typeof IntersectionObserverEntry === "function"
      ? (getDesc(IntersectionObserverEntry.prototype, "target") || {{}}).get
      : null;
  const ioInterGet =
    typeof IntersectionObserverEntry === "function"
      ? (getDesc(IntersectionObserverEntry.prototype, "isIntersecting") || {{}}).get
      : null;

  const nodes = new MapCtor();
  const elemIds = new WeakMapCtor();
  const near = new SetCtor();
  const settled = new SetCtor();
  let attached = false;
  let io = null;
  let sweepIter = null;
  let waiting = false;
  let scheduled = false;
  let nextWake = 0;

  // One notice per empty read. A moving layout can cross the margin every
  // frame, so coalesce further crossings at the old idle cadence.
  const notify = () => {{
    if (!waiting || scheduled || !applyFn(setSize, near, [])) return;
    const now = clock();
    if (now < nextWake) {{
      scheduled = true;
      later(() => {{ scheduled = false; notify(); }}, nextWake - now);
      return;
    }}
    waiting = false;
    nextWake = now + 120;
    applyFn(post, handler, [WAKE]);
  }};

  const parseId = (raw) => {{
    if (typeof raw !== "string" || raw.length === 0) return -1;
    if (raw.length > 1 && applyFn(charCodeAt, raw, [0]) === 48) return -1;
    let value = 0;
    for (let i = 0; i < raw.length; i++) {{
      const code = applyFn(charCodeAt, raw, [i]);
      if (code < 48 || code > 57) return -1;
      value = value * 10 + (code - 48);
      if (value >= COUNT) return -1;
    }}
    return isInteger(value) ? value : -1;
  }};

  const viewHeight = () => {{
    const h = innerHeightGet ? applyFn(innerHeightGet, window, []) : window.innerHeight;
    return typeof h === "number" && h > 0 ? h : 800;
  }};

  const scrollRoot = () =>
    (scrollingElGet && applyFn(scrollingElGet, document, [])) ||
    (docElGet && applyFn(docElGet, document, [])) ||
    null;

  const currentScrollY = () => {{
    const y = scrollYGet ? applyFn(scrollYGet, window, []) : 0;
    const root = scrollRoot();
    const top = root && scrollTopGet ? applyFn(scrollTopGet, root, []) : 0;
    return y > top ? y : top;
  }};

  const docScrollHeight = () => {{
    const root = scrollRoot();
    return root && scrollHeightGet ? applyFn(scrollHeightGet, root, []) : 0;
  }};

  const isNearRect = (el, vh) => {{
    if (applyFn(getClientRects, el, []).length === 0) return false;
    const rect = applyFn(getRect, el, []);
    return rect.bottom >= -MARGIN && rect.top <= vh + MARGIN;
  }};

  const attach = () => {{
    if (attached) return;
    attached = true;
    if (IOCtor && ioObserve) {{
      try {{
        io = new IOCtor(
          (entries) => {{
            for (let i = 0; i < entries.length; i++) {{
              const entry = entries[i];
              const target = ioTargetGet ? applyFn(ioTargetGet, entry, []) : entry.target;
              const id = applyFn(weakGet, elemIds, [target]);
              if (id === undefined || applyFn(setHas, settled, [id])) continue;
              const vis = ioInterGet ? applyFn(ioInterGet, entry, []) : entry.isIntersecting;
              if (vis) applyFn(setAdd, near, [id]);
              else applyFn(setDelete, near, [id]);
            }}
            notify();
          }},
          {{ rootMargin: MARGIN + "px 0px " + MARGIN + "px 0px", threshold: 0 }}
        );
      }} catch (_) {{
        io = null;
      }}
    }}
    const list = applyFn(qsa, document, ["[" + ATTR + "]"]);
    for (let i = 0; i < list.length; i++) {{
      const el = list[i];
      const raw = applyFn(getAttr, el, [ATTR]);
      applyFn(removeAttr, el, [ATTR]);
      const id = parseId(raw);
      if (id < 0 || applyFn(mapHas, nodes, [id])) continue;
      applyFn(mapSet, nodes, [id, el]);
      applyFn(weakSet, elemIds, [el, id]);
      if (io) applyFn(ioObserve, io, [el]);
    }}
  }};

  const ready = readyStateGet ? applyFn(readyStateGet, document, []) : document.readyState;
  if (ready === "loading") {{
    applyFn(addEventListener, document, ["DOMContentLoaded", attach, {{ once: true }}]);
  }} else {{
    attach();
  }}

  const poll = (tok) => {{
    if (tok !== TOKEN) return "retry";
    waiting = false;
    const state = readyStateGet ? applyFn(readyStateGet, document, []) : document.readyState;
    if (!attached && state !== "loading") attach();
    if (!attached) return "retry";
    let out = "";
    let emitted = 0;
    if (io) {{
      const iter = applyFn(setValues, near, []);
      for (
        let step = applyFn(setIterNext, iter, []);
        !step.done && emitted < MAX_IDS;
        step = applyFn(setIterNext, iter, [])
      ) {{
        const id = step.value;
        if (applyFn(setHas, settled, [id])) continue;
        const el = applyFn(mapGet, nodes, [id]);
        if (!el || (isConnectedGet && !applyFn(isConnectedGet, el, []))) {{
          applyFn(setAdd, settled, [id]);
          applyFn(setDelete, near, [id]);
          applyFn(mapDelete, nodes, [id]);
          if (el && ioUnobserve) {{
            try {{
              applyFn(ioUnobserve, io, [el]);
            }} catch (_) {{}}
          }}
          continue;
        }}
        if (emitted > 0) out += ",";
        out += id;
        emitted++;
      }}
      if (emitted === 0 && isConnectedGet) {{
        if (!sweepIter) sweepIter = applyFn(mapEntries, nodes, []);
        for (let checked = 0; checked < MAX_IDS; checked++) {{
          const step = applyFn(mapIterNext, sweepIter, []);
          if (step.done) {{
            sweepIter = null;
            break;
          }}
          const id = step.value[0];
          const el = step.value[1];
          if (!el || !applyFn(isConnectedGet, el, [])) {{
            applyFn(setAdd, settled, [id]);
            applyFn(setDelete, near, [id]);
            applyFn(mapDelete, nodes, [id]);
            if (el && ioUnobserve) {{
              try {{
                applyFn(ioUnobserve, io, [el]);
              }} catch (_) {{}}
            }}
          }}
        }}
      }}
    }} else {{
      const vh = viewHeight();
      const iter = applyFn(mapEntries, nodes, []);
      for (
        let step = applyFn(mapIterNext, iter, []);
        !step.done && emitted < MAX_IDS;
        step = applyFn(mapIterNext, iter, [])
      ) {{
        const pair = step.value;
        const id = pair[0];
        const el = pair[1];
        if (applyFn(setHas, settled, [id])) continue;
        if (!el || (isConnectedGet && !applyFn(isConnectedGet, el, []))) {{
          applyFn(setAdd, settled, [id]);
          applyFn(mapDelete, nodes, [id]);
          continue;
        }}
        if (isNearRect(el, vh)) {{
          if (emitted > 0) out += ",";
          out += id;
          emitted++;
        }}
      }}
    }}
    if (emitted === 0 && mapSizeGet && applyFn(mapSizeGet, nodes, []) === 0) {{
      return null;
    }}
    if (emitted === 0) {{
      if (!io || !post) return "retry";
      waiting = true;
    }}
    return out;
  }};

  const apply = (tok, id, kind, payload) => {{
    if (tok !== TOKEN) return false;
    if (!isInteger(id) || id < 0 || id >= COUNT || applyFn(setHas, settled, [id])) return false;
    applyFn(setAdd, settled, [id]);
    applyFn(setDelete, near, [id]);
    const el = applyFn(mapGet, nodes, [id]);
    applyFn(mapDelete, nodes, [id]);
    if (!el) return false;
    if (io && ioUnobserve) {{
      try {{
        applyFn(ioUnobserve, io, [el]);
      }} catch (_) {{}}
    }}
    if (isConnectedGet && !applyFn(isConnectedGet, el, [])) return false;
    if (kind === "unchanged") return true;
    try {{
      const scrollBefore = currentScrollY();
      const beforeRect = applyFn(getRect, el, []);
      const above = scrollBefore > 0 && beforeRect.bottom <= 0;
      const beforeHeight = above ? docScrollHeight() : 0;
      if (kind === "html" || kind === "video") {{
        if (!innerHTMLSet || typeof payload !== "string") return false;
        applyFn(innerHTMLSet, el, [payload]);
        const button = kind === "video" && applyFn(querySelector, el, ["button"]);
        if (button) {{
          const open = (event) => {{
            if (event.isTrusted) applyFn(postMessage, ipc, ["open:" + id + ":" + TOKEN]);
          }};
          applyFn(addEventListener, button, ["click", open]);
        }}
      }} else if (kind === "refused") {{
        const parent = parentNodeGet ? applyFn(parentNodeGet, el, []) : null;
        if (!parent || !textContentSet || typeof payload !== "string") return false;
        const note = applyFn(createElement, document, ["div"]);
        applyFn(setAttr, note, ["role", "note"]);
        applyFn(setAttr, note, ["dir", "auto"]);
        applyFn(setAttr, note, ["class", "ai-figure-note"]);
        applyFn(textContentSet, note, [payload]);
        const next = nextSiblingGet ? applyFn(nextSiblingGet, el, []) : null;
        applyFn(insertBefore, parent, [note, next]);
      }} else {{
        return false;
      }}
      if (above && scrollByFn) {{
        const heightDelta = docScrollHeight() - beforeHeight;
        const alreadyMoved = currentScrollY() - scrollBefore;
        const missing = heightDelta - alreadyMoved;
        if (missing !== 0) {{
          applyFn(scrollByFn, window, [0, missing]);
        }}
      }}
      return true;
    }} catch (_) {{
      return false;
    }}
  }};

  defineProperty(window, BRIDGE, {{
    value: freeze({{ poll, apply }}),
    writable: false,
    configurable: false,
    enumerable: false,
  }});
}})"#,
        max_ids = POLL_BATCH_LIMIT,
    );
    Arc::from(script)
}

/// Parse an untrusted renderer poll reply (`poll(token)`) using a single JSON
/// shape: `"null"` signals no remaining observable marked nodes (`Done`),
/// an empty string waits for the observer, "retry" requests a timed retry, and a string of
/// comma-separated decimal IDs yields up to [`POLL_BATCH_LIMIT`] deduplicated
/// in-range IDs. Replies exceeding [`POLL_REPLY_BYTE_LIMIT`] are rejected
/// before JSON parsing.
pub fn parse_poll_reply(raw: &str, count: usize) -> PollReply {
    if count == 0 {
        return PollReply::Done;
    }
    if raw.is_empty() {
        return PollReply::Retry;
    }
    if raw.len() > POLL_REPLY_BYTE_LIMIT {
        return PollReply::Invalid;
    }
    let trimmed = raw.trim();
    if trimmed == "null" {
        return PollReply::Done;
    }
    let Ok(text) = serde_json::from_str::<String>(trimmed) else {
        return PollReply::Invalid;
    };
    if text.is_empty() {
        return PollReply::Empty;
    }
    if text == "retry" {
        return PollReply::Retry;
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for part in text.split(',') {
        if out.len() >= POLL_BATCH_LIMIT {
            break;
        }
        if part.is_empty()
            || (part.len() > 1 && part.starts_with('0'))
            || !part.bytes().all(|b| b.is_ascii_digit())
        {
            continue;
        }
        let Ok(id) = part.parse::<usize>() else {
            continue;
        };
        if id < count && seen.insert(id) {
            out.push(id);
        }
    }
    if out.is_empty() {
        PollReply::Invalid
    } else {
        PollReply::Ids(out)
    }
}

/// What Git answered for a pointer.
enum Read {
    Diff(Vec<git::File>),
    Code(String),
}

impl Read {
    /// The memory it holds, roughly.
    fn size(&self) -> usize {
        match self {
            Self::Diff(files) => {
                let row = |row: &git::Row| match row {
                    git::Row::Hunk(text) | git::Row::Remark(text) => text.capacity(),
                    git::Row::Line { text, .. } => text.capacity(),
                    git::Row::Binary => 0,
                };
                let file = |file: &git::File| {
                    file.path.capacity()
                        + file.from.as_ref().map_or(0, String::capacity)
                        + file.rows.capacity() * size_of::<git::Row>()
                        + file.rows.iter().map(row).sum::<usize>()
                };
                files.capacity() * size_of::<git::File>() + files.iter().map(file).sum::<usize>()
            }
            Self::Code(text) => text.capacity(),
        }
    }
}

/// Keep `read` under `key`, charged once even when another read stored the
/// same answer meanwhile.
fn remember(cache: &mut (Answers, usize), key: (PathBuf, Question), read: Arc<Read>) {
    let charge = |read: &Read| {
        read.size() + size_of::<(PathBuf, Question)>() + key.0.capacity() + key.1.held()
    };
    if let Some(old) = cache.0.remove(&key) {
        cache.1 = cache.1.saturating_sub(charge(&old));
    }
    let size = charge(&read);
    if cache.1 + size > CACHE_LIMIT {
        *cache = Default::default();
    }
    cache.1 += size;
    cache.0.insert(key, read);
}

/// What Git reads for a pointer, all its answer depends on: not the
/// repository's name, already matched to the clone, nor a code pointer's
/// lines, chosen from the whole file afterwards.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Question {
    Diff {
        base: String,
        head: String,
        paths: Option<Vec<String>>,
    },
    File {
        commit: String,
        path: String,
    },
}

impl Question {
    fn of(pointer: &Pointer) -> Self {
        match pointer {
            Pointer::Diff {
                base, head, paths, ..
            } => Self::Diff {
                base: base.clone(),
                head: head.clone(),
                paths: paths.clone(),
            },
            Pointer::Code { commit, path, .. } => Self::File {
                commit: commit.clone(),
                path: path.clone(),
            },
        }
    }

    /// The memory its strings hold.
    fn held(&self) -> usize {
        match self {
            Self::Diff { base, head, paths } => {
                let paths = paths.as_ref().map_or(0, |paths| {
                    paths.capacity() * size_of::<String>()
                        + paths.iter().map(String::capacity).sum::<usize>()
                });
                base.capacity() + head.capacity() + paths
            }
            Self::File { commit, path } => commit.capacity() + path.capacity(),
        }
    }
}

/// Answers by the clone (its common Git directory) that gave them.
type Answers = HashMap<(PathBuf, Question), Arc<Read>>;

/// The session's answers and the memory they hold.
static CACHE: LazyLock<Mutex<(Answers, usize)>> = LazyLock::new(Default::default);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Markers {
    json: bool,
    git: bool,
    video: bool,
    /// Byte offset immediately after the last `data-agent-interface-{json,code,diff,video}`
    /// marker, so `pointer::scan` can stop once all open blocks close past it.
    last_end: usize,
}

impl Markers {
    fn any(self) -> bool {
        self.json || self.git || self.video
    }
}

const MARKER_PREFIX: &[u8] = b"data-agent-interface-"; // 'f'/'F' is at index 16.
const MARKER_F_OFFSET: usize = 16;
const MARKER_KIND_OFFSET: usize = MARKER_PREFIX.len() - MARKER_F_OFFSET; // 5
const MARKER_FULL_LEN: usize = MARKER_PREFIX.len() + 5; // The longest kind: `video`.

/// Marks what `bytes` holds whole. A marker cut off at their end is found in
/// the next piece, which begins with this one's last `MARKER_FULL_LEN - 1`.
fn scan_markers_slice(bytes: &[u8], base_offset: usize, markers: &mut Markers) {
    for pos in memchr::memchr2_iter(b'f', b'F', bytes) {
        let kind_at = pos + MARKER_KIND_OFFSET;
        if pos < MARKER_F_OFFSET
            || !bytes
                .get(pos - MARKER_F_OFFSET..kind_at)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(MARKER_PREFIX))
        {
            continue;
        }
        let is = |kind: &str| {
            bytes
                .get(kind_at..kind_at + kind.len())
                .is_some_and(|found| found.eq_ignore_ascii_case(kind.as_bytes()))
        };
        let (found, len) = if is("json") {
            (&mut markers.json, 4)
        } else if is("code") || is("diff") {
            (&mut markers.git, 4)
        } else if is("video") {
            (&mut markers.video, 5)
        } else {
            continue;
        };
        *found = true;
        markers.last_end = markers.last_end.max(base_offset + kind_at + len);
    }
}

/// Single-pass `memchr`-accelerated ASCII case-insensitive precheck for
/// `data-agent-interface-json`, `-code`, `-diff` and `-video`.
/// Ordinary `<figure>` elements without a pointer attribute bypass `html5ever`.
fn scan_markers(html: &str, until: &Until) -> Markers {
    const CHUNK: usize = 256 * 1024;
    let bytes = html.as_bytes();
    let mut markers = Markers::default();
    let mut start = 0usize;
    while start < bytes.len() {
        if until.passed() {
            return Markers::default();
        }
        let end = (start + CHUNK).min(bytes.len());
        let window_start = start.saturating_sub(MARKER_FULL_LEN - 1);
        scan_markers_slice(&bytes[window_start..end], window_start, &mut markers);
        start = end;
    }
    markers
}

/// Streaming precheck over a verified [`StagedDocument`] using `FileExt::read_at`
/// in bounded chunks so pages without figures never allocate a full HTML copy.
fn scan_markers_staged(
    staged: &agent_interface_roster::views::StagedDocument,
    until: &Until,
) -> Markers {
    const CHUNK: usize = 256 * 1024;
    const OVERLAP: usize = MARKER_FULL_LEN - 1;
    let total = staged.html_len();
    let mut markers = Markers::default();
    let mut buf = vec![0u8; OVERLAP + CHUNK];
    let mut carry = 0usize;
    let mut offset = 0u64;
    while offset < total {
        if until.passed() {
            return Markers::default();
        }
        let Ok(n) = staged.read_html_range(offset, &mut buf[carry..carry + CHUNK]) else {
            return Markers::default();
        };
        if n == 0 {
            break;
        }
        let filled = carry + n;
        let Ok(base) = usize::try_from(offset.saturating_sub(carry as u64)) else {
            return Markers::default();
        };
        scan_markers_slice(&buf[..filled], base, &mut markers);
        offset += n as u64;
        carry = filled.min(OVERLAP);
        buf.copy_within(filled - carry..filled, 0);
    }
    markers
}

/// Scan `body` (in memory or staged in a verified temporary file) for eligible
/// Git pointers (when `allow_git` is true), named videos and tagged JSON blocks,
/// returning `None` when the page holds none or when `until` passes before scanning
/// finishes. Call this off the UI thread.
pub fn prepare_body(
    body: &agent_interface_roster::views::DocumentBody,
    allow_git: bool,
    until: &Until,
) -> Option<Prepared> {
    match body {
        agent_interface_roster::views::DocumentBody::Memory(html) => {
            prepare(html, allow_git, until)
        }
        agent_interface_roster::views::DocumentBody::Staged(staged) => {
            let mut markers = scan_markers_staged(staged, until);
            markers.git &= allow_git;
            if !markers.any() || until.passed() {
                return None;
            }
            let html = staged.read_html_string().ok()?;
            if until.passed() {
                return None;
            }
            prepare_with_markers(&html, markers, until)
        }
    }
}

/// Scan `html` for eligible Git pointers (when `allow_git` is true), named videos
/// and tagged JSON blocks, returning `None` when the page holds none or when `until`
/// passes before scanning finishes. Call this off the UI thread.
pub fn prepare(html: &str, allow_git: bool, until: &Until) -> Option<Prepared> {
    let mut markers = scan_markers(html, until);
    markers.git &= allow_git;
    prepare_with_markers(html, markers, until)
}

fn prepare_with_markers(html: &str, wanted: Markers, until: &Until) -> Option<Prepared> {
    if !wanted.any() {
        return None;
    }
    let found = pointer::scan(html, until, wanted);
    if until.passed() || (found.pointers.is_empty() && found.json.is_empty()) {
        return None;
    }
    let mut items: Vec<(usize, Entry)> =
        Vec::with_capacity(found.pointers.len() + found.json.len());
    for item in found.pointers {
        let Some(insert_at) = item.content.start.checked_sub(1) else {
            continue;
        };
        if html.as_bytes().get(insert_at) != Some(&b'>') {
            continue;
        }
        let caption = item.caption.map(|range| Caption {
            html: html[range.clone()].to_owned(),
            range,
        });
        let entry = match item.names {
            Names::Git(pointer) => Entry::Git { pointer, caption },
            Names::Video(video_id) => Entry::Video { video_id, caption },
        };
        items.push((insert_at, entry));
    }
    for (range, body) in found.json {
        let Some(insert_at) = range.start.checked_sub(1) else {
            continue;
        };
        if html.as_bytes().get(insert_at) != Some(&b'>') {
            continue;
        }
        let entry = match body {
            JsonBody::Text(text) => Entry::Json { text },
            JsonBody::TooLarge => Entry::JsonTooLarge,
        };
        items.push((insert_at, entry));
    }
    if items.is_empty() || until.passed() {
        return None;
    }
    items.sort_unstable_by_key(|(insert_at, _)| *insert_at);
    let marker_attr = format!("data-ai-f-{}", uuid::Uuid::new_v4().simple());
    let bridge_name = format!("__ai_fig_{}", uuid::Uuid::new_v4().simple());
    let token = uuid::Uuid::new_v4().simple().to_string();
    let mut marker_inserts = Vec::with_capacity(items.len());
    let mut entries = Vec::with_capacity(items.len());
    for (id, (insert_at, entry)) in items.into_iter().enumerate() {
        marker_inserts.push((insert_at, format!(r#" {marker_attr}="{id}""#)));
        entries.push(entry);
    }
    if until.passed() {
        return None;
    }
    let init_script = build_init_script(&marker_attr, &bridge_name, &token, entries.len());
    let poll_script = build_poll_script(&bridge_name, &token);
    if until.passed() {
        return None;
    }
    Some(Prepared {
        markers: marker_inserts,
        #[cfg(test)]
        marker_attr,
        bridge_name,
        token,
        entries,
        init_script,
        poll_script,
    })
}

/// Serial off-thread resolver for one [`Prepared`] Document page.
pub struct Resolver {
    prepared: Arc<Prepared>,
    folders: Vec<PathBuf>,
    checkouts: Option<Vec<Checkout>>,
}

impl Resolver {
    /// Create a serial resolver for `prepared`. Pass empty `folders` for peer
    /// shares so no local Git command ever runs.
    pub fn new(prepared: Arc<Prepared>, folders: Vec<PathBuf>) -> Self {
        Self {
            prepared,
            folders,
            checkouts: None,
        }
    }

    /// Resolve figure `id` within its own per-figure `until` deadline.
    pub fn resolve(&mut self, id: usize, until: &Until) -> Rendered {
        if until.is_cancelled() {
            return Rendered::Unchanged;
        }
        let Some(entry) = self.prepared.entries.get(id) else {
            return Rendered::Unchanged;
        };
        match entry {
            // Its card is made from `Prepared::video`.
            Entry::Video { .. } => Rendered::Unchanged,
            Entry::JsonTooLarge => {
                Rendered::Refused("JSON figure exceeded the 1 MiB source limit.".into())
            }
            Entry::Json { text } => match json::render(text, json::VIEW_LIMIT, until) {
                Ok(html) => {
                    if until.is_cancelled() {
                        Rendered::Unchanged
                    } else if until.passed() {
                        Rendered::Refused("JSON figure timed out before completing.".into())
                    } else {
                        Rendered::Html(html)
                    }
                }
                Err(json::RenderError::ViewLimit) => {
                    Rendered::Refused("JSON figure exceeded the 8 MiB rendered view limit.".into())
                }
                Err(json::RenderError::TimedOut) => {
                    Rendered::Refused("JSON figure timed out before completing.".into())
                }
                Err(json::RenderError::Invalid) => Rendered::Unchanged,
            },
            Entry::Git { pointer, caption } => {
                if self.folders.is_empty() {
                    return Rendered::Unchanged;
                }
                let (mut checkouts, mut discovery_incomplete) = match self.checkouts.take() {
                    Some(cached) => (cached, false),
                    None => checkout::checkouts(&self.folders, until),
                };
                if until.is_cancelled() {
                    return Rendered::Unchanged;
                }
                let read = answer_git(
                    pointer,
                    &self.folders,
                    &mut checkouts,
                    &mut discovery_incomplete,
                    until,
                );
                if !discovery_incomplete && !until.is_cancelled() {
                    self.checkouts = Some(checkouts);
                }
                let read = match read {
                    Ok(read) => read,
                    Err(error) => return refusal_for_git(error),
                };
                let caption = caption.as_ref().map(|c| c.html.as_str());
                let view = match (pointer, &*read) {
                    (Pointer::Diff { .. }, Read::Diff(files)) => {
                        render::diff(files, caption, GIT_VIEW_LIMIT)
                    }
                    (Pointer::Code { path, lines, .. }, Read::Code(text)) => {
                        render::code(path, text, *lines, caption, GIT_VIEW_LIMIT)
                    }
                    _ => Err(render::RenderError::Unchanged),
                };
                if until.is_cancelled() {
                    return Rendered::Unchanged;
                }
                if until.passed() {
                    return Rendered::Refused("Git figure timed out before completing.".into());
                }
                match view {
                    Ok(html) => Rendered::Html(html),
                    Err(render::RenderError::RowLimit) => {
                        Rendered::Refused("Git figure exceeded the 20,000-row limit.".into())
                    }
                    Err(render::RenderError::ViewLimit) => Rendered::Refused(
                        "Git figure exceeded the 32 MiB rendered view limit.".into(),
                    ),
                    Err(render::RenderError::Unchanged) => Rendered::Unchanged,
                }
            }
        }
    }
}

fn refusal_for_git(error: git::ReadError) -> Rendered {
    match error {
        git::ReadError::Unchanged => Rendered::Unchanged,
        git::ReadError::TimedOut => {
            Rendered::Refused("Git figure timed out before completing.".into())
        }
        git::ReadError::OutputLimit => {
            Rendered::Refused("Git figure exceeded the 4 MiB Git output limit.".into())
        }
        git::ReadError::ChangeLimit => {
            Rendered::Refused("Git diff exceeded the 2,000 changed-file limit.".into())
        }
        git::ReadError::BigBlob => {
            Rendered::Refused("Git diff includes a changed file larger than 16 MiB.".into())
        }
        git::ReadError::RowLimit => {
            Rendered::Refused("Git figure exceeded the 20,000-row limit.".into())
        }
    }
}

struct ProbeOutcome {
    result: Result<Arc<Read>, git::ReadError>,
    stale: bool,
    /// True when at least one verified clone of `pointer.repo()` answered
    /// `has_commits` cleanly, distinguishing a genuinely missing commit/path
    /// from an incomplete discovery timeout.
    verified_match: bool,
}

fn finalize_probe(
    result: Result<Arc<Read>, git::ReadError>,
    verified_match: bool,
    discovery_incomplete: bool,
) -> Result<Arc<Read>, git::ReadError> {
    match result {
        Ok(read) => Ok(read),
        Err(git::ReadError::Unchanged) if discovery_incomplete && !verified_match => {
            Err(git::ReadError::TimedOut)
        }
        Err(error) => Err(error),
    }
}

/// Resolve `pointer` against eligible local checkouts, re-verifying both the
/// checkout and the required commits on disk even on session cache hits.
/// Updates `discovery_incomplete` on stale rediscovery so callers cache only
/// completed discovery.
fn answer_git(
    pointer: &Pointer,
    folders: &[PathBuf],
    checkouts: &mut Vec<Checkout>,
    discovery_incomplete: &mut bool,
    until: &Until,
) -> Result<Arc<Read>, git::ReadError> {
    if until.is_cancelled() {
        return Err(git::ReadError::Unchanged);
    }
    if until.passed() {
        return Err(git::ReadError::TimedOut);
    }
    let first = answer_from_checkouts(pointer, checkouts, until);
    if let Ok(read) = first.result {
        return Ok(read);
    }
    if !first.stale {
        return finalize_probe(first.result, first.verified_match, *discovery_incomplete);
    }
    if until.is_cancelled() {
        *discovery_incomplete = true;
        return Err(git::ReadError::Unchanged);
    }
    if until.passed() {
        *discovery_incomplete = true;
        return Err(git::ReadError::TimedOut);
    }
    // A previously discovered checkout changed on disk; re-scan candidate
    // folders once for this figure so replacement clones are re-validated.
    let (fresh, fresh_incomplete) = checkout::checkouts(folders, until);
    *discovery_incomplete = fresh_incomplete;
    if until.is_cancelled() {
        return Err(git::ReadError::Unchanged);
    }
    *checkouts = fresh;
    if until.passed() {
        return Err(git::ReadError::TimedOut);
    }
    let retried = answer_from_checkouts(pointer, checkouts, until);
    let verified_match = first.verified_match || retried.verified_match;
    let result = match (retried.result, first.result) {
        (Ok(read), _) => Ok(read),
        (Err(git::ReadError::Unchanged), Err(prior)) if prior != git::ReadError::Unchanged => {
            Err(prior)
        }
        (other, _) => other,
    };
    finalize_probe(result, verified_match, *discovery_incomplete)
}

fn answer_from_checkouts(pointer: &Pointer, checkouts: &[Checkout], until: &Until) -> ProbeOutcome {
    let commits: [&str; 2] = match pointer {
        Pointer::Diff { base, head, .. } => [base.as_str(), head.as_str()],
        Pointer::Code { commit, .. } => [commit.as_str(), commit.as_str()],
    };
    let commit_count = match pointer {
        Pointer::Diff { .. } => 2,
        Pointer::Code { .. } => 1,
    };
    let cache = || CACHE.lock().unwrap_or_else(|error| error.into_inner());
    let fail = |error, stale, verified_match| ProbeOutcome {
        result: Err(error),
        stale,
        verified_match,
    };
    let deadline_outcome = |stale, verified_match| {
        if until.is_cancelled() {
            Some(fail(git::ReadError::Unchanged, stale, verified_match))
        } else if until.passed() {
            Some(fail(git::ReadError::TimedOut, stale, verified_match))
        } else {
            None
        }
    };
    let step_error = |error: git::ReadError,
                      record_refusal: bool,
                      last_refusal: &mut Option<git::ReadError>,
                      stale: bool,
                      verified_match: bool|
     -> Option<ProbeOutcome> {
        match error {
            git::ReadError::TimedOut => {
                *last_refusal = Some(git::ReadError::TimedOut);
                until
                    .passed()
                    .then(|| fail(git::ReadError::TimedOut, stale, verified_match))
            }
            git::ReadError::Unchanged if until.is_cancelled() => {
                Some(fail(git::ReadError::Unchanged, stale, verified_match))
            }
            refusal if record_refusal && refusal != git::ReadError::Unchanged => {
                *last_refusal = Some(refusal);
                None
            }
            _ => None,
        }
    };
    let mut stale = false;
    let mut verified_match = false;
    let mut last_refusal = None;
    for checkout in checkouts
        .iter()
        .filter(|checkout| checkout.is(pointer.repo()))
    {
        if let Some(outcome) = deadline_outcome(stale, verified_match) {
            return outcome;
        }
        // Re-verify the checkout on disk before trusting any cached entry: the
        // folder may now hold another clone, a partial clone, or no repo.
        let verified = match checkout::inspect(checkout.top(), until) {
            Ok(Some(verified)) => verified,
            Ok(None) => {
                stale = true;
                continue;
            }
            Err(error) => {
                if let Some(outcome) =
                    step_error(error, false, &mut last_refusal, stale, verified_match)
                {
                    return outcome;
                }
                continue;
            }
        };
        if verified.common() != checkout.common() || !verified.is(pointer.repo()) {
            stale = true;
            continue;
        }
        let present = match git::has_commits(checkout.top(), &commits[..commit_count], until) {
            Ok(present) => present,
            Err(error) => {
                if let Some(outcome) =
                    step_error(error, true, &mut last_refusal, stale, verified_match)
                {
                    return outcome;
                }
                continue;
            }
        };
        verified_match = true;
        if !present.into_iter().all(|ok| ok) {
            continue;
        }
        if let Some(outcome) = deadline_outcome(stale, verified_match) {
            return outcome;
        }
        let key = (checkout.common().to_owned(), Question::of(pointer));
        if let Some(read) = cache().0.get(&key).cloned() {
            return ProbeOutcome {
                result: Ok(read),
                stale,
                verified_match,
            };
        }
        let read = match pointer {
            Pointer::Diff {
                base, head, paths, ..
            } => git::diff_checked(checkout.top(), base, head, paths.as_deref(), until)
                .map(Read::Diff),
            Pointer::Code { commit, path, .. } => {
                git::file_checked(checkout.top(), commit, path, until).map(Read::Code)
            }
        };
        match read {
            Ok(read) => {
                let read = Arc::new(read);
                remember(&mut cache(), key, read.clone());
                return ProbeOutcome {
                    result: Ok(read),
                    stale,
                    verified_match,
                };
            }
            Err(git::ReadError::Unchanged) => continue,
            Err(refusal) => {
                last_refusal = Some(refusal);
                if refusal == git::ReadError::TimedOut && until.passed() {
                    return ProbeOutcome {
                        result: Err(refusal),
                        stale,
                        verified_match,
                    };
                }
            }
        }
    }
    ProbeOutcome {
        result: Err(last_refusal.unwrap_or(git::ReadError::Unchanged)),
        stale,
        verified_match,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_interface_code::git::fixtures::{git, repository};
    use std::time::{Duration, Instant};

    /// Far enough off that a loaded machine running every test at once
    /// still finishes well before it.
    fn later() -> Until {
        Until::new(Instant::now() + Duration::from_secs(120))
    }

    #[test]
    fn lazy_prepare_and_resolve_renders_views_and_rechecks_cache_hits() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("checkout");
        std::fs::create_dir(&dir).unwrap();
        let (first, second) = repository(&dir, "https://github.com/Owner/Name.git");
        let before = "<!doctype html><script>let a = 1;</script><p>Intro</p>";
        let html = format!(
            r#"{before}<figure data-agent-interface-diff="1" data-repo="owner/name" data-base="{first}" data-head="{second}" data-paths='["a.txt"]'><figcaption>The <b>fix</b></figcaption></figure><figure data-agent-interface-code="1" data-repo="owner/name" data-commit="{second}" data-path="a.txt" data-lines="2"></figure><pre data-agent-interface-json=1>[123]</pre><p>End</p>"#
        );
        let folders = vec![
            root.path().join("missing"),
            dir.join("sub-folder-that-is-absent"),
            dir.clone(),
        ];

        let prepared = Arc::new(prepare(&html, true, &later()).unwrap());
        assert_eq!(prepared.count(), 3);
        // Inert random marker attributes are returned at the three start-tag
        // offsets without retaining a second copy of the page HTML.
        let attr = prepared.marker_attr();
        let marked = prepared.apply_to(&html);
        assert!(marked.contains(&format!(r#" {attr}="0">"#)));
        assert!(marked.contains(&format!(r#" {attr}="1">"#)));
        assert!(marked.contains(&format!(r#" {attr}="2">"#)));
        assert!(marked.contains("<figcaption>The <b>fix</b></figcaption>"));
        assert_eq!(marked.matches("<script").count(), 1);

        // Scanning the same HTML from a verified staged file yields the exact
        // same marker offsets and resolved figures as in-memory scanning.
        let mut staged_file = tempfile::tempfile_in(root.path()).unwrap();
        std::io::Write::write_all(&mut staged_file, html.as_bytes()).unwrap();
        let staged = agent_interface_roster::views::StagedDocument::from_file(
            staged_file,
            html.len() as u64,
            Vec::new(),
            Vec::new(),
            &|| true,
        )
        .unwrap();
        let staged_prepared = Arc::new(
            prepare_body(
                &agent_interface_roster::views::DocumentBody::Staged(Arc::new(staged)),
                true,
                &later(),
            )
            .unwrap(),
        );
        assert_eq!(staged_prepared.count(), prepared.count());
        assert_eq!(
            staged_prepared
                .markers()
                .iter()
                .map(|(at, _)| *at)
                .collect::<Vec<_>>(),
            prepared
                .markers()
                .iter()
                .map(|(at, _)| *at)
                .collect::<Vec<_>>(),
        );
        let mut staged_resolver = Resolver::new(Arc::clone(&staged_prepared), folders.clone());

        let mut resolver = Resolver::new(Arc::clone(&prepared), folders.clone());
        let Rendered::Html(diff_view) = resolver.resolve(0, &later()) else {
            panic!("expected diff html");
        };
        assert!(diff_view.contains(
            r#"<details open dir="ltr" class="ai-git"><summary class="ai-git-caption" dir="auto">The <b>fix</b></summary><div class="ai-git-head">a.txt</div><div class="ai-git-scroll">"#
        ));
        assert!(diff_view.contains(r#"<td class="ai-git-s">+</td><td class="ai-git-t">TWO</td>"#));

        let Rendered::Html(code_view) = resolver.resolve(1, &later()) else {
            panic!("expected code html");
        };
        assert!(code_view.contains("<summary>a.txt · lines 2–2</summary>"));

        let Rendered::Html(json_view) = resolver.resolve(2, &later()) else {
            panic!("expected json html");
        };
        assert!(json_view.contains("ai-json-number"));
        assert_eq!(
            staged_resolver.resolve(0, &later()),
            Rendered::Html(diff_view.clone())
        );
        assert_eq!(
            staged_resolver.resolve(1, &later()),
            Rendered::Html(code_view.clone())
        );
        assert_eq!(
            staged_resolver.resolve(2, &later()),
            Rendered::Html(json_view.clone())
        );

        // Cache hit succeeds when blobs are gone but commits remain in the checkout.
        for blob in [format!("{first}:a.txt"), format!("{second}:a.txt")] {
            let id = git(&dir, &["rev-parse", &blob]);
            std::fs::remove_file(dir.join(".git/objects").join(&id[..2]).join(&id[2..])).unwrap();
        }
        assert_eq!(resolver.resolve(0, &later()), Rendered::Html(diff_view));
        assert_eq!(resolver.resolve(1, &later()), Rendered::Html(code_view));

        // Empty folders never hit Git cache.
        let mut no_folders = Resolver::new(Arc::clone(&prepared), Vec::new());
        assert_eq!(no_folders.resolve(0, &later()), Rendered::Unchanged);
        assert_eq!(no_folders.resolve(1, &later()), Rendered::Unchanged);
        assert_eq!(no_folders.resolve(2, &later()), Rendered::Html(json_view));

        // Replacing .git invalidates cached answers on the next lazy resolve.
        std::fs::remove_dir_all(dir.join(".git")).unwrap();
        git(&dir, &["init", "-q"]);
        git(
            &dir,
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/Owner/Name.git",
            ],
        );
        assert_eq!(resolver.resolve(0, &later()), Rendered::Unchanged);
        assert_eq!(resolver.resolve(1, &later()), Rendered::Unchanged);
    }

    /// A marker of four letters or five is found wherever the border of two
    /// pieces cuts it, in memory and staged, with nothing after it.
    #[test]
    fn a_marker_across_two_pieces_is_found() {
        const PIECE: usize = 256 * 1024;
        for kind in ["diff", "video"] {
            let marker = format!("data-agent-interface-{kind}");
            for before in 0..=marker.len() {
                let html = format!("{}{marker}", " ".repeat(PIECE - before));
                let place = format!("{kind}, {before} bytes before the border");
                let found = scan_markers(&html, &later());
                assert_eq!(found.last_end, html.len(), "{place}");

                let mut file = tempfile::tempfile().unwrap();
                std::io::Write::write_all(&mut file, html.as_bytes()).unwrap();
                let staged = agent_interface_roster::views::StagedDocument::from_file(
                    file,
                    html.len() as u64,
                    Vec::new(),
                    Vec::new(),
                    &|| true,
                )
                .unwrap();
                let found = scan_markers_staged(&staged, &later());
                assert_eq!(found.last_end, html.len(), "{place}, staged");
            }
        }
    }

    #[test]
    fn removes_64_git_and_16_json_page_count_limits() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("checkout");
        std::fs::create_dir(&dir).unwrap();
        let (_, second) = repository(&dir, "https://github.com/Owner/Name.git");

        let mut html = String::new();
        for _ in 0..70 {
            html.push_str(&format!(
                r#"<figure data-agent-interface-code="1" data-repo="owner/name" data-commit="{second}" data-path="a.txt" data-lines="1"></figure>"#
            ));
        }
        for i in 0..20 {
            html.push_str(&format!(r#"<pre data-agent-interface-json="1">{i}</pre>"#));
        }

        let prepared = Arc::new(prepare(&html, true, &later()).unwrap());
        assert_eq!(prepared.count(), 90);
        let mut resolver = Resolver::new(Arc::clone(&prepared), vec![dir]);
        // Resolve well past the old 64 Git pointer and 16 JSON block cutoffs.
        let Rendered::Html(git_70) = resolver.resolve(69, &later()) else {
            panic!("expected 70th git figure to resolve");
        };
        assert!(git_70.contains("<summary>a.txt · lines 1–1</summary>"));
        let Rendered::Html(json_20) = resolver.resolve(89, &later()) else {
            panic!("expected 20th json figure to resolve");
        };
        assert!(json_20.contains("19"));
    }

    #[test]
    fn json_tree_decodes_html_and_preserves_keys_numbers_and_depth() {
        let start = "<p>é</p><PRE title='a>b' DATA-AGENT-INTERFACE-JSON=&#49;>";
        let end = "</PRE ><p>after</p>";
        let content = r#"{"z":1.2300E+004,"a":[{"&lt;x&gt;":"&amp;lt;"}],"z":-0,"\u0061":123456789012345678901234567890}"#;
        let prepared =
            Arc::new(prepare(&format!("{start}{content}{end}"), false, &later()).unwrap());
        let mut resolver = Resolver::new(prepared, Vec::new());
        let Rendered::Html(html) = resolver.resolve(0, &later()) else {
            panic!("expected json view");
        };
        assert!(html.contains("<details open><summary>{4}</summary>"));
        assert!(html.contains(
            "<details open><summary><span class=\"ai-json-key\">&quot;a&quot;</span>: [1]</summary>"
        ));
        assert!(html.contains("<details><summary>{1}</summary>"));
        let tokens = [
            "&quot;z&quot;",
            "1.2300E+004",
            "&quot;a&quot;",
            "&quot;&lt;x&gt;&quot;",
            "&quot;&amp;lt;&quot;",
            "&quot;z&quot;",
            "-0",
            r#"&quot;\u0061&quot;"#,
            "123456789012345678901234567890",
        ];
        let mut rest = html.as_str();
        for token in tokens {
            rest = rest.split_once(token).unwrap().1;
        }
        assert_eq!(html.matches("ai-json-key").count(), 5);
        assert!(!html.contains("<x>"));
        for (raw, expected) in [
            ("true", "ai-json-bool"),
            ("null", "ai-json-null"),
            ("[]", "[0]</summary>"),
            ("{}", "{0}</summary>"),
        ] {
            let p = Arc::new(prepare(&format!("{start}{raw}{end}"), false, &later()).unwrap());
            let mut r = Resolver::new(p, Vec::new());
            let Rendered::Html(rendered) = r.resolve(0, &later()) else {
                panic!("expected rendered json for {raw}");
            };
            assert!(rendered.contains(expected));
        }
    }

    #[test]
    fn peer_shares_skip_git_pointers_without_touching_git() {
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let git_only = format!(
            r#"<figure data-agent-interface-code="1" data-repo="owner/name" data-commit="{commit}" data-path="a.txt"></figure>"#
        );
        assert!(prepare(&git_only, false, &later()).is_none());

        let mixed = format!(r#"{git_only}<pre data-agent-interface-json="1">[1,2]</pre>"#);
        let prepared = Arc::new(prepare(&mixed, false, &later()).unwrap());
        assert_eq!(prepared.count(), 1);
        let mut resolver = Resolver::new(prepared, Vec::new());
        assert!(matches!(resolver.resolve(0, &later()), Rendered::Html(_)));
        assert_eq!(resolver.resolve(1, &later()), Rendered::Unchanged);
    }

    /// A copy kept from a peer is searched for videos, though not for Git. What
    /// a page asks for counts only with its token and a figure's number.
    #[test]
    fn a_page_can_only_ask_with_its_token() {
        let id = "0123456789abcdef0123456789abcdef";
        let html = format!(
            r#"<pre data-agent-interface-json="1">1</pre><figure data-agent-interface-video="1" data-video="{id}"><figcaption>A <b>boat</b></figcaption></figure>"#
        );
        let prepared = prepare(&html, false, &later()).unwrap();
        assert_eq!(prepared.video(0), None);
        assert_eq!(prepared.video(1), Some((id, Some("A <b>boat</b>"))));
        assert_eq!(prepared.opens(&prepared.word(1)), Some(1));
        for word in [
            "open:1".to_owned(),
            "open:1:".to_owned(),
            format!("open:1:{}", "0".repeat(32)),
            prepared.word(1).replace("open:1", "open:-1"),
            prepared.word(1).replace("open", "focus"),
        ] {
            assert_eq!(prepared.opens(&word), None, "{word}");
        }
    }

    #[test]
    fn parse_poll_reply_validates_single_json_shape_and_terminal_status() {
        assert_eq!(parse_poll_reply("null", 5), PollReply::Done);
        assert_eq!(parse_poll_reply("", 5), PollReply::Retry);
        assert_eq!(parse_poll_reply(r#""retry""#, 5), PollReply::Retry);
        assert_eq!(parse_poll_reply("\"\"", 5), PollReply::Empty);
        assert_eq!(
            parse_poll_reply("\"2,0,2,01,99,-1,abc,1\"", 5),
            PollReply::Ids(vec![2, 0, 1])
        );
        assert_eq!(parse_poll_reply("[0,1]", 5), PollReply::Invalid);
        assert_eq!(parse_poll_reply("{}", 5), PollReply::Invalid);
        assert_eq!(parse_poll_reply("\"99,abc\"", 5), PollReply::Invalid);
        assert_eq!(parse_poll_reply("\"0\"", 0), PollReply::Done);
        // Oversized replies are rejected before parsing.
        let huge = format!("\"{}\"", "0,".repeat(POLL_REPLY_BYTE_LIMIT));
        assert_eq!(parse_poll_reply(&huge, 10), PollReply::Invalid);
        // Reply ID count is bounded to POLL_BATCH_LIMIT.
        let many = format!(
            "\"{}\"",
            (0..32).map(|i| i.to_string()).collect::<Vec<_>>().join(",")
        );
        assert_eq!(
            parse_poll_reply(&many, 200),
            PollReply::Ids((0..POLL_BATCH_LIMIT).collect())
        );
    }

    #[test]
    fn per_figure_resource_refusals_and_timeout_continue_after_failure() {
        // Oversized JSON source (>1 MiB) produces an explicit resource refusal
        // while a following valid JSON block still resolves cleanly.
        let huge_json = format!("\"{}\"", "a".repeat(json::SOURCE_LIMIT + 16));
        let html = format!(
            r#"<pre data-agent-interface-json="1">{huge_json}</pre><pre data-agent-interface-json="1">{{"ok":true}}</pre><pre data-agent-interface-json="1">not json</pre>"#
        );
        let prepared = Arc::new(prepare(&html, false, &later()).unwrap());
        assert_eq!(prepared.count(), 3);
        let mut resolver = Resolver::new(Arc::clone(&prepared), Vec::new());
        assert!(matches!(
            resolver.resolve(0, &later()),
            Rendered::Refused(msg) if msg.contains("1 MiB")
        ));
        assert!(matches!(resolver.resolve(1, &later()), Rendered::Html(_)));
        // Syntax error leaves the element untouched (no resource refusal note).
        assert_eq!(resolver.resolve(2, &later()), Rendered::Unchanged);

        // An expired per-figure deadline produces a timeout refusal without
        // blocking a subsequent figure with a fresh deadline; cancellation
        // leaves the figure untouched.
        let expired = Until::new(Instant::now());
        assert!(matches!(
            resolver.resolve(1, &expired),
            Rendered::Refused(msg) if msg.contains("timed out")
        ));
        let cancelled = later();
        cancelled.cancel();
        assert_eq!(resolver.resolve(1, &cancelled), Rendered::Unchanged);
        assert!(matches!(resolver.resolve(1, &later()), Rendered::Html(_)));
    }

    #[test]
    fn a_pointer_git_cannot_answer_stays_unchanged() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("checkout");
        std::fs::create_dir(&dir).unwrap();
        let (_, second) = repository(&dir, "git@github.com:owner/name.git");
        git(
            &dir,
            &[
                "remote",
                "add",
                "other",
                "git@github.com:owner/elsewhere.git",
            ],
        );
        let pointer = |repo: &str, commit: &str| {
            format!(
                r#"<figure data-agent-interface-code="1" data-repo="{repo}" data-commit="{commit}" data-path="a.txt"></figure>"#
            )
        };
        let folders = vec![dir];
        for html in [
            pointer("owner/name", &second[..12]),
            "<p>No pointers</p>".into(),
        ] {
            assert!(prepare(&html, true, &later()).is_none(), "{html}");
        }
        for html in [
            pointer("owner/elsewhere", &second),
            pointer("owner/name", &"f".repeat(40)),
        ] {
            let prepared = Arc::new(prepare(&html, true, &later()).unwrap());
            let mut resolver = Resolver::new(prepared, folders.clone());
            assert_eq!(resolver.resolve(0, &later()), Rendered::Unchanged, "{html}");
        }
        let prepared = Arc::new(prepare(&pointer("owner/name", &second), true, &later()).unwrap());
        let mut resolver = Resolver::new(prepared, folders);
        assert!(matches!(resolver.resolve(0, &later()), Rendered::Html(_)));
    }

    #[test]
    fn incomplete_discovery_is_not_cached_and_distinguishes_missing_commit() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("checkout");
        let other = root.path().join("other");
        std::fs::create_dir(&dir).unwrap();
        std::fs::create_dir(&other).unwrap();
        let (_, second) = repository(&dir, "git@github.com:owner/name.git");
        repository(&other, "git@github.com:someone/else.git");

        let html = format!(
            r#"<figure data-agent-interface-code="1" data-repo="owner/name" data-commit="{second}" data-path="a.txt"></figure>"#
        );
        let prepared = Arc::new(prepare(&html, true, &later()).unwrap());
        let mut resolver = Resolver::new(prepared, vec![dir.clone()]);

        // Discovery timeout on an expired deadline surfaces TimedOut and leaves
        // `checkouts` uncached so the next figure with a fresh deadline succeeds.
        assert!(matches!(
            resolver.resolve(0, &Until::new(Instant::now())),
            Rendered::Refused(msg) if msg.contains("timed out")
        ));
        assert!(resolver.checkouts.is_none());
        assert!(matches!(resolver.resolve(0, &later()), Rendered::Html(_)));
        assert!(resolver.checkouts.is_some());

        let (matched, _) = checkout::checkouts(std::slice::from_ref(&dir), &later());
        let (unrelated, _) = checkout::checkouts(std::slice::from_ref(&other), &later());
        let valid_ptr = Pointer::Code {
            repo: "owner/name".into(),
            commit: second,
            path: "a.txt".into(),
            lines: None,
        };
        let missing_ptr = Pointer::Code {
            repo: "owner/name".into(),
            commit: "f".repeat(40),
            path: "a.txt".into(),
            lines: None,
        };

        // Incomplete discovery with no matching clone surfaces discovery timeout.
        let mut empty = Vec::new();
        let mut incomplete = true;
        assert_eq!(
            answer_git(&valid_ptr, &[], &mut empty, &mut incomplete, &later()).err(),
            Some(git::ReadError::TimedOut)
        );
        assert!(incomplete);
        let mut unrelated_list = unrelated;
        assert_eq!(
            answer_git(
                &valid_ptr,
                &[],
                &mut unrelated_list,
                &mut incomplete,
                &later()
            )
            .err(),
            Some(git::ReadError::TimedOut)
        );
        assert!(incomplete);

        // Partial list with a healthy match answers without clearing incomplete,
        // and a known matched repo lacking the commit stays Unchanged.
        let mut partial = matched;
        assert!(answer_git(&valid_ptr, &[], &mut partial, &mut incomplete, &later()).is_ok());
        assert!(incomplete);
        assert_eq!(
            answer_git(&missing_ptr, &[], &mut partial, &mut incomplete, &later()).err(),
            Some(git::ReadError::Unchanged)
        );
        assert!(incomplete);
    }
}
