//! Quiet inline media lines for declared `{{media:NAME}}` references in
//! streamed Documents.
//!
//! Declared media references render as plain inline-styled text (`NAME · SIZE`,
//! or `NAME · SIZE · REASON` when unavailable): replacing visible HTML text, or
//! placed before the outermost `<video>`/`<audio>` player when referenced in
//! `src` (hiding that player only when nothing in it can play). Everywhere else
//! the reference stays as written, and a scan timeout leaves every reference as
//! written without affecting assets or figures.

use std::{
    cell::{Cell, RefCell},
    fmt::Write as _,
};

use agent_interface_roster::{
    media::Descriptor,
    views::{MediaReference, StagedDocument},
};
use html5ever::{
    tendril::StrTendril,
    tokenizer::{
        BufferQueue, Tag, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts,
        states::RawKind,
    },
};

use super::super::{artifact_web::Patch, connections};
use crate::code_figures::{Until, tag_start};

/// Maximum bytes fed to `html5ever` at once, matching `code_figures::pointer`.
const STEP: usize = 1024;

/// Attributes inserted immediately after `<video` or `<audio` to hide an
/// unplayable outermost player (in HTML, the first duplicate attribute wins).
const HIDE_PLAYER_ATTRS: &str = r#" hidden style="display:none!important""#;

/// Minimal inline styles that work under both Document content policies
/// (`style-src 'unsafe-inline' data:`) and wrap long names without cutting them.
const INLINE_STYLE: &str = "overflow-wrap:anywhere;opacity:0.8";
const BLOCK_STYLE: &str = "display:block;max-width:100%;overflow-wrap:anywhere;font-size:0.9em;opacity:0.8;margin:0.25em 0";

/// Produce non-overlapping [`Patch::Text`] patches for declared media
/// references in `staged`, bounded by `until`.
///
/// Returns an empty list when there are no declared media references, when the
/// staged HTML cannot be read here, or when `until` expires before scanning
/// finishes (leaving every reference as written).
pub(super) fn patches(staged: &StagedDocument, until: &Until) -> Vec<Patch> {
    if staged.media_refs().is_empty() || until.passed() {
        return Vec::new();
    }
    let Ok(html) = staged.read_html_string() else {
        return Vec::new();
    };
    if until.passed() {
        return Vec::new();
    }
    scan_html(&html, staged.media(), staged.media_refs(), until)
}

/// Short reason appended when a media object is not `available`.
/// `missing` avoids claiming deletion because 404 may also be an unreasoned miss.
fn availability_reason(availability: &str) -> Option<&'static str> {
    match availability {
        "available" => None,
        "missing" => Some("not found"),
        "offline" => Some("the machine holding it is offline"),
        "changed" => Some("changed since publication"),
        "revoked" => Some("access revoked"),
        "unsupported" => Some("not supported"),
        _ => Some("not available"),
    }
}

/// Escape HTML special characters, backslashes and control characters in an authored media name.
fn escape_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '`' => out.push_str("&#96;"),
            '\\' => out.push_str("&#92;"),
            c if c.is_control() => {
                let _ = write!(out, "&#x{:x};", c as u32);
            }
            _ => out.push(ch),
        }
    }
    out
}

fn words(descriptor: &Descriptor) -> String {
    let name = escape_name(&descriptor.name);
    let size = connections::size(descriptor.size_bytes);
    match availability_reason(&descriptor.availability) {
        Some(reason) => format!("{name} · {size} · {reason}"),
        None => format!("{name} · {size}"),
    }
}

fn line(descriptor: &Descriptor, style: &str) -> String {
    format!(r#"<span style="{style}">{}</span>"#, words(descriptor))
}

/// How every media reference starts. Fed alone, it tells whether the
/// reference is visible text before any of its name is read as HTML.
const REFERENCE_OPENER: &str = "{{media:";

fn scan_html(
    html: &str,
    media: &[Descriptor],
    media_refs: &[MediaReference],
    until: &Until,
) -> Vec<Patch> {
    let stop_after = media_refs
        .last()
        .and_then(|r| usize::try_from(r.range.end).ok())
        .unwrap_or(html.len())
        .min(html.len());
    let tokenizer = Tokenizer::new(
        Sink {
            scan: RefCell::new(Scan {
                html,
                media,
                media_refs,
                markup_end: 0,
                player: None,
                raw: false,
                text: false,
                patches: Vec::new(),
            }),
            end: Cell::new(0),
            foreign: Cell::new(0),
        },
        TokenizerOpts {
            discard_bom: false,
            ..TokenizerOpts::default()
        },
    );
    let queue = BufferQueue::default();
    let bytes = html.as_bytes();
    let (mut start, mut ref_idx) = (0usize, 0usize);

    while start < html.len() {
        if until.passed() {
            return Vec::new();
        }
        let next_ref_edge = match media_refs.get(ref_idx) {
            Some(r) => {
                let (r_start, r_end) = (r.range.start as usize, r.range.end as usize);
                if start == r_start {
                    tokenizer.sink.scan.borrow_mut().text = false;
                }
                let opened = r_start + REFERENCE_OPENER.len();
                if start < r_start {
                    r_start
                } else if start < opened {
                    opened
                } else {
                    r_end
                }
            }
            None => html.len(),
        };
        let mut step_end = (start + STEP).min(html.len());
        while !html.is_char_boundary(step_end) {
            step_end -= 1;
        }
        // Bound the '>' search to the current feed window so long stretches
        // without '>' (e.g. inline data: images) stay linear, not quadratic.
        let next_gt =
            memchr::memchr(b'>', &bytes[start..step_end]).map_or(step_end, |at| start + at + 1);
        let end = next_gt.min(next_ref_edge);

        tokenizer.sink.end.set(end);
        queue.push_back(StrTendril::from_slice(&html[start..end]));
        let _ = tokenizer.feed(&queue);

        let mut scan = tokenizer.sink.scan.borrow_mut();
        let mut next = end;
        if let Some(r) = media_refs.get(ref_idx) {
            let (r_start, r_end) = (r.range.start as usize, r.range.end as usize);
            if scan.text
                && end == r_start + REFERENCE_OPENER.len()
                && let Some(descriptor) = media.get(r.media_index)
            {
                scan.patches.push(Patch::Text {
                    range: r.range.clone(),
                    text: line(descriptor, INLINE_STYLE),
                });
                // The line replaces the name, so a name written like a tag
                // is never read as one.
                scan.markup_end = r_end;
                next = r_end;
            }
            if next == r_end {
                ref_idx += 1;
            }
        }
        if scan.markup_end >= stop_after && scan.player.is_none() {
            break;
        }
        start = next;
    }

    if until.passed() {
        return Vec::new();
    }
    let mut scan = tokenizer.sink.scan.into_inner();
    if let Some(player) = scan.player.take() {
        scan.finish_player(player);
    }
    scan.patches
}

struct Sink<'a> {
    scan: RefCell<Scan<'a>>,
    end: Cell<usize>,
    /// Depth of open `<svg>` and `<math>` elements. Odd foreign nesting keeps
    /// depth above 0 and leaves references as written, which is the safe result.
    foreign: Cell<u32>,
}

impl TokenSink for Sink<'_> {
    type Handle = ();

    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let mut result = TokenSinkResult::Continue;
        match token {
            Token::TagToken(tag) => {
                let (end, foreign) = (self.end.get(), self.foreign.get());
                let mut scan = self.scan.borrow_mut();
                if scan.raw {
                    if tag.kind == TagKind::EndTag {
                        scan.raw = false;
                    }
                    scan.markup_end = end;
                    return result;
                }
                match tag.kind {
                    TagKind::StartTag if matches!(&*tag.name, "svg" | "math") => {
                        if !tag.self_closing {
                            self.foreign.set(foreign + 1);
                        }
                    }
                    TagKind::StartTag if foreign == 0 => {
                        let raw_kind = match &*tag.name {
                            "script" => Some(TokenSinkResult::RawData(RawKind::ScriptData)),
                            "style" | "xmp" | "iframe" | "noembed" | "noframes" | "noscript" => {
                                Some(TokenSinkResult::RawData(RawKind::Rawtext))
                            }
                            "textarea" | "title" => Some(TokenSinkResult::RawData(RawKind::Rcdata)),
                            "plaintext" => Some(TokenSinkResult::Plaintext),
                            _ => None,
                        };
                        if let Some(kind) = raw_kind {
                            scan.raw = true;
                            result = kind;
                        } else if matches!(&*tag.name, "video" | "audio") {
                            scan.start_player(&tag, end);
                        } else if &*tag.name == "source" && scan.player.is_some() {
                            scan.source_in_player(&tag, end);
                        }
                    }
                    TagKind::EndTag if matches!(&*tag.name, "svg" | "math") => {
                        self.foreign.set(foreign.saturating_sub(1));
                    }
                    TagKind::EndTag if foreign == 0 => scan.end_player(&tag.name),
                    _ => {}
                }
                scan.markup_end = end;
            }
            Token::CommentToken(_) | Token::DoctypeToken(_) => {
                self.scan.borrow_mut().markup_end = self.end.get();
            }
            Token::CharacterTokens(_) => {
                let mut scan = self.scan.borrow_mut();
                if self.foreign.get() == 0 && !scan.raw && scan.player.is_none() {
                    scan.text = true;
                }
            }
            Token::NullCharacterToken | Token::EOFToken | Token::ParseError(_) => {}
        }
        result
    }

    fn adjusted_current_node_present_but_not_in_html_namespace(&self) -> bool {
        self.foreign.get() > 0
    }
}

struct Player {
    kind: &'static str,
    tag_start: usize,
    after_name: usize,
    /// `None` = no `src` attribute; `Some(true)` = media ref; `Some(false)` = non-media `src`.
    own_src_media: Option<bool>,
    has_non_media_source: bool,
    media_indices: Vec<usize>,
    nested: usize,
}

struct Scan<'a> {
    html: &'a str,
    media: &'a [Descriptor],
    media_refs: &'a [MediaReference],
    markup_end: usize,
    player: Option<Player>,
    raw: bool,
    text: bool,
    patches: Vec<Patch>,
}

impl Scan<'_> {
    fn src_media(&self, tag: &Tag, tag_end: usize) -> Option<Option<usize>> {
        let value = &*tag
            .attrs
            .iter()
            .find(|attr| &*attr.name.local == "src")?
            .value;
        let (from, to) = (self.markup_end as u64, tag_end as u64);
        let start_idx = self.media_refs.partition_point(|r| r.range.start < from);
        let found = self.media_refs[start_idx..]
            .iter()
            .take_while(|r| r.range.start < to)
            .find_map(|r| {
                let raw = (r.range.end <= to)
                    .then(|| self.html.get(r.range.start as usize..r.range.end as usize))??;
                value.contains(raw).then_some(r.media_index)
            });
        Some(found)
    }

    fn start_player(&mut self, tag: &Tag, tag_end: usize) {
        let (kind, open) = if &*tag.name == "video" {
            ("video", "<video")
        } else {
            ("audio", "<audio")
        };
        let src = self.src_media(tag, tag_end);
        let media_idx = src.flatten();
        if let Some(player) = &mut self.player {
            if player.kind == kind {
                player.nested += 1;
            }
            if let Some(idx) = media_idx
                && !player.media_indices.contains(&idx)
            {
                player.media_indices.push(idx);
            }
            return;
        }
        let Some(start) = tag_start(self.html, self.markup_end, tag_end, open) else {
            return;
        };
        self.player = Some(Player {
            kind,
            tag_start: start,
            after_name: start + open.len(),
            own_src_media: src.map(|m| m.is_some()),
            has_non_media_source: false,
            media_indices: media_idx.into_iter().collect(),
            nested: 0,
        });
    }

    fn source_in_player(&mut self, tag: &Tag, tag_end: usize) {
        let media_idx = self.src_media(tag, tag_end).flatten();
        let Some(player) = &mut self.player else {
            return;
        };
        if let Some(idx) = media_idx {
            if !player.media_indices.contains(&idx) {
                player.media_indices.push(idx);
            }
        } else {
            player.has_non_media_source = true;
        }
    }

    fn end_player(&mut self, name: &str) {
        let Some(player) = self.player.as_mut() else {
            return;
        };
        if player.kind != name {
            return;
        }
        if player.nested > 0 {
            player.nested -= 1;
            return;
        }
        if let Some(player) = self.player.take() {
            self.finish_player(player);
        }
    }

    fn finish_player(&mut self, player: Player) {
        let lines: String = player
            .media_indices
            .iter()
            .filter_map(|&idx| self.media.get(idx).map(|d| line(d, BLOCK_STYLE)))
            .collect();
        if lines.is_empty() {
            return;
        }
        let tag_start = player.tag_start as u64;
        self.patches.push(Patch::Text {
            range: tag_start..tag_start,
            text: lines,
        });
        if player.own_src_media.unwrap_or(!player.has_non_media_source) {
            let after_name = player.after_name as u64;
            self.patches.push(Patch::Text {
                range: after_name..after_name,
                text: HIDE_PLAYER_ATTRS.to_owned(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::Write as _,
        sync::Arc,
        time::{Duration, Instant},
    };

    use agent_interface_roster::views::{DocumentBody, StagedAsset};

    use super::*;
    use crate::desktop::views::artifact_web::PageSource;

    fn descriptor(name: &str, size_bytes: u64, availability: &str) -> Descriptor {
        Descriptor {
            media_id: "019a7b20-1f00-7a52-8b13-6c4d2e9f0a17".into(),
            name: name.into(),
            mime: "video/webm".into(),
            size_bytes,
            version: "a".repeat(64),
            availability: availability.into(),
        }
    }

    fn stage(
        html: &str,
        media: Vec<Descriptor>,
        assets: Vec<(&str, &[u8])>,
    ) -> Arc<StagedDocument> {
        let dir = tempfile::tempdir().unwrap();
        let mut file = tempfile::tempfile_in(dir.path()).unwrap();
        file.write_all(html.as_bytes()).unwrap();
        let mut offset = html.len() as u64;
        let mut staged_assets = Vec::with_capacity(assets.len());
        for (name, bytes) in assets {
            file.write_all(bytes).unwrap();
            staged_assets.push(StagedAsset {
                name: name.into(),
                offset,
                len: bytes.len() as u64,
            });
            offset += bytes.len() as u64;
        }
        Arc::new(
            StagedDocument::from_file(file, html.len() as u64, staged_assets, media, &|| true)
                .unwrap(),
        )
    }

    fn render_with_media(staged: Arc<StagedDocument>, until: &Until) -> String {
        let mut all_patches: Vec<Patch> = staged
            .asset_refs()
            .iter()
            .map(|r| Patch::Asset {
                range: r.range.clone(),
                asset_index: r.asset_index,
                media_type: r.media_type,
            })
            .collect();
        all_patches.extend(patches(&staged, until));
        let source = PageSource::new(DocumentBody::Staged(staged), all_patches);
        String::from_utf8(source.render_bytes().unwrap()).unwrap()
    }

    fn live_until() -> Until {
        Until::new(Instant::now() + Duration::from_secs(30))
    }

    #[test]
    fn visible_text_reference_replaces_with_name_size_and_wraps_long_name() {
        let long_name = format!("{}.webm", "very-long-recording-name-".repeat(12));
        let html = format!("<p>Recording: {{{{media:{long_name}}}}}</p>");
        let staged = stage(
            &html,
            vec![descriptor(&long_name, 20 * 1024 * 1024 * 1024, "available")],
            Vec::new(),
        );
        let rendered = render_with_media(staged, &live_until());
        assert!(!rendered.contains("{{media:"));
        assert!(rendered.contains(&format!("{long_name} · 20.0 GB</span>")));
        assert!(rendered.contains("overflow-wrap:anywhere"));
        assert!(!rendered.contains("text-overflow:ellipsis"));
    }

    #[test]
    fn video_src_and_source_emit_line_before_outermost_player() {
        let html = concat!(
            r#"<video src="{{media:clip.webm}}#t=10"></video>"#,
            r#"<audio><source src="{{media:talk.ogg}}"></audio>"#,
            r#"<video><audio src="{{media:nested.mp3}}"></audio></video>"#,
        );
        let staged = stage(
            html,
            vec![
                descriptor("clip.webm", 1_572_864, "available"),
                descriptor("talk.ogg", 512, "offline"),
                descriptor("nested.mp3", 1024, "available"),
            ],
            Vec::new(),
        );
        let rendered = render_with_media(staged, &live_until());
        let clip_line = rendered.find("clip.webm · 1.5 MB").unwrap();
        let first_video = rendered
            .find(r#"<video hidden style="display:none!important" src="{{media:clip.webm}}#t=10">"#)
            .unwrap();
        assert!(clip_line < first_video);

        let talk_line = rendered
            .find("talk.ogg · 512 bytes · the machine holding it is offline")
            .unwrap();
        let first_audio = rendered.find("<audio").unwrap();
        assert!(talk_line < first_audio);

        let nested_line = rendered.find("nested.mp3 · 1 KB").unwrap();
        let outer_video = rendered.rfind("<video").unwrap();
        let inner_audio = rendered.rfind("<audio").unwrap();
        assert!(nested_line < outer_video && outer_video < inner_audio);
        assert!(rendered.contains(r#"<audio src="{{media:nested.mp3}}"></audio>"#));
    }

    #[test]
    fn player_with_media_src_and_asset_source_is_hidden() {
        let html = r#"<video style="display:block" src="{{media:main.webm}}"><source src="{{asset:fallback.mp4}}"></video>"#;
        let staged = stage(
            html,
            vec![descriptor("main.webm", 4096, "available")],
            vec![("fallback.mp4", b"mp4bytes")],
        );
        let rendered = render_with_media(staged, &live_until());
        let line_at = rendered.find("main.webm · 4 KB").unwrap();
        let hidden_tag = rendered
            .find(r#"<video hidden style="display:none!important" style="display:block""#)
            .unwrap();
        assert!(line_at < hidden_tag);
        assert!(rendered.contains("data:video/mp4;base64,"));
    }

    #[test]
    fn player_with_mixed_sources_keeps_player_visible() {
        let html = r#"<video><source src="{{media:remote.webm}}"><source src="{{asset:local.mp4}}"></video>"#;
        let staged = stage(
            html,
            vec![descriptor("remote.webm", 8192, "offline")],
            vec![("local.mp4", b"mp4bytes")],
        );
        let rendered = render_with_media(staged, &live_until());
        let line_at = rendered
            .find("remote.webm · 8 KB · the machine holding it is offline")
            .unwrap();
        let video_at = rendered.find("<video>").unwrap();
        assert!(line_at < video_at);
        assert!(!rendered.contains("display:none!important"));
        assert!(rendered.contains("data:video/mp4;base64,"));
    }

    #[test]
    fn player_with_all_media_sources_is_hidden() {
        let html = r#"<video><source src="{{media:first.webm}}"><source src="{{media:second.mp4}}"></video>"#;
        let staged = stage(
            html,
            vec![
                descriptor("first.webm", 2048, "available"),
                descriptor("second.mp4", 4096, "missing"),
            ],
            Vec::new(),
        );
        let rendered = render_with_media(staged, &live_until());
        let first_at = rendered.find("first.webm · 2 KB").unwrap();
        let second_at = rendered.find("second.mp4 · 4 KB · not found").unwrap();
        let video_at = rendered
            .find(r#"<video hidden style="display:none!important">"#)
            .unwrap();
        assert!(first_at < second_at && second_at < video_at);
    }

    #[test]
    fn non_visible_contexts_and_unknown_name_stay_as_written() {
        let html = concat!(
            r#"<script>const s = "{{media:clip.webm}}";</script>{{media:clip.webm}}"#,
            r#"<style>/* {{media:clip.webm}} */</style>"#,
            r#"<!-- {{media:clip.webm}} -->{{media:clip.webm}}"#,
            r#"<svg><style/><text>{{media:clip.webm}}</text></svg>"#,
            r#"<math><mtext>{{media:clip.webm}}</mtext></math>"#,
            r#"<title>{{media:clip.webm}}</title>"#,
            r#"<textarea>{{media:clip.webm}}</textarea>"#,
            r#"<div title="{{media:clip.webm}}"></div>"#,
            r#"<video src="{{asset:ok.mp4}}"><p>Fallback {{media:clip.webm}}</p></video>"#,
            r#"<p>{{media:unknown.webm}}</p>"#,
        );
        let staged = stage(
            html,
            vec![descriptor("clip.webm", 1024, "available")],
            vec![("ok.mp4", b"mp4")],
        );
        let rendered = render_with_media(staged, &live_until());
        assert!(rendered.contains(r#"<script>const s = "{{media:clip.webm}}";</script><span "#));
        assert!(rendered.contains(r#"<style>/* {{media:clip.webm}} */</style>"#));
        assert!(rendered.contains(r#"<!-- {{media:clip.webm}} --><span "#));
        assert!(rendered.contains(r#"<svg><style/><text>{{media:clip.webm}}</text></svg>"#));
        assert!(rendered.contains(r#"<math><mtext>{{media:clip.webm}}</mtext></math>"#));
        assert!(rendered.contains(r#"<title>{{media:clip.webm}}</title>"#));
        assert!(rendered.contains(r#"<textarea>{{media:clip.webm}}</textarea>"#));
        assert!(rendered.contains(r#"<div title="{{media:clip.webm}}"></div>"#));
        assert!(rendered.contains(r#"<p>Fallback {{media:clip.webm}}</p>"#));
        assert!(rendered.contains(r#"<p>{{media:unknown.webm}}</p>"#));
        assert_eq!(rendered.matches("clip.webm · 1 KB</span>").count(), 2);
    }

    #[test]
    fn a_name_written_like_a_tag_is_replaced_whole_and_leaves_later_references() {
        let names = ["a<video>b.mp4", "a<script>b.mp4", "a<b.mp4", "clip.mp4"];
        let html = concat!(
            "<p>{{media:a<video>b.mp4}}</p><p>{{media:a<script>b.mp4}}</p>",
            "<p>{{media:a<b.mp4}}</p><video src=\"{{media:clip.mp4}}\"></video>",
            "<p>{{media:clip.mp4}}</p>",
        );
        let media = names.map(|name| descriptor(name, 1024, "available"));
        let rendered = render_with_media(stage(html, media.into(), Vec::new()), &live_until());
        for name in ["a&lt;video&gt;b.mp4", "a&lt;script&gt;b.mp4", "a&lt;b.mp4"] {
            assert!(
                rendered.contains(&format!("{name} · 1 KB</span></p>")),
                "{name}"
            );
        }
        assert_eq!(rendered.matches("clip.mp4 · 1 KB</span>").count(), 2);
        assert!(rendered.contains("<video hidden "));
    }

    #[test]
    fn media_name_escapes_html_special_and_control_characters() {
        let hostile = "a&b<c>d\"e'f`g\\h\x00\n\r\x07";
        assert_eq!(
            words(&descriptor(hostile, 512, "available")),
            "a&amp;b&lt;c&gt;d&quot;e&#39;f&#96;g&#92;h&#x0;&#xa;&#xd;&#x7; · 512 bytes"
        );
    }

    #[test]
    fn expired_scan_leaves_every_media_reference_as_written_and_keeps_assets() {
        let html = concat!(
            r#"<img src="{{asset:plot.png}}">"#,
            r#"<p>{{media:clip.webm}}</p>"#,
            r#"<video src="{{media:clip.webm}}"></video>"#,
        );
        let staged = stage(
            html,
            vec![descriptor("clip.webm", 2048, "available")],
            vec![("plot.png", b"\x89PNG")],
        );
        let expired = Until::new(Instant::now());
        let rendered = render_with_media(staged, &expired);
        assert!(rendered.contains("data:image/png;base64,"));
        assert!(rendered.contains(r#"<p>{{media:clip.webm}}</p>"#));
        assert!(rendered.contains(r#"<video src="{{media:clip.webm}}"></video>"#));
        assert!(!rendered.contains("display:none!important"));
    }

    #[test]
    fn availability_reasons_cover_each_status() {
        for (status, expected) in [
            ("available", None),
            ("missing", Some("not found")),
            ("offline", Some("the machine holding it is offline")),
            ("changed", Some("changed since publication")),
            ("revoked", Some("access revoked")),
            ("unsupported", Some("not supported")),
            ("other", Some("not available")),
        ] {
            assert_eq!(availability_reason(status), expected, "{status}");
        }
    }
}
