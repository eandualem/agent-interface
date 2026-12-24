//! Static HTML views of diffs and code. Each opens and closes natively as
//! `<details open>`; the host stylesheet (`assets/document/theme.css`) draws
//! them in the theme's `--ai-*` colours. Every text from Git is escaped.

use std::fmt::Write;

use super::git::{File, ROW_LIMIT, Row};

/// Why rendering a Git figure did not produce HTML.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RenderError {
    /// Leave the authored figure untouched (empty or invalid line range).
    Unchanged,
    /// Exceeded [`ROW_LIMIT`] lines.
    RowLimit,
    /// Rendered view HTML exceeded the per-figure byte limit.
    ViewLimit,
}

/// A diff's view, or an error if it would be longer than `limit` bytes. One
/// file is one `<details open>`, its summary the caption, given as authored
/// HTML, with the file's header under it, or else the header. Several files
/// are one `<details open>` per file inside another, whose summary is the
/// caption or their count.
pub fn diff(files: &[File], caption: Option<&str>, limit: usize) -> Result<String, RenderError> {
    let header = |file: &File| {
        let mut header = String::new();
        if let Some(from) = &file.from {
            escape(from, &mut header);
            header.push_str(" → ");
        }
        escape(&file.path, &mut header);
        // A file with no lines to show says what changed.
        header.push_str(match (file.status, &file.rows[..]) {
            ('A', [] | [Row::Binary]) => " (added)",
            ('D', [] | [Row::Binary]) => " (deleted)",
            ('R', [] | [Row::Binary]) => " (renamed)",
            ('M', []) => " (mode changed)",
            _ => "",
        });
        header
    };
    let mut out = String::new();
    if let [file] = files {
        open(&mut out, caption, &header(file));
        table(&mut out, &file.rows, limit)?;
    } else {
        let count = format!("{} files changed", files.len());
        view(&mut out, "ai-git", caption);
        if caption.is_none() {
            let _ = write!(out, "{count}</summary>");
        }
        // A captioned diff with no files says so under its caption.
        if caption.is_some() && files.is_empty() {
            let _ = write!(out, r#"<div class="ai-git-head">{count}</div>"#);
        }
        for file in files {
            let _ = write!(
                out,
                r#"<details open class="ai-git-file"><summary>{}</summary>"#,
                header(file)
            );
            table(&mut out, &file.rows, limit)?;
            out.push_str("</details>");
        }
    }
    out.push_str("</details>");
    if out.len() <= limit {
        Ok(out)
    } else {
        Err(RenderError::ViewLimit)
    }
}

/// A code view of `text`, numbered from its first line, or an error when the
/// file has none of `lines`, or more than [`ROW_LIMIT`] of them, or the view
/// would be longer than `limit` bytes. Its summary is the caption, with the
/// file's header under it, or else the header.
pub fn code(
    path: &str,
    text: &str,
    lines: Option<(u32, u32)>,
    caption: Option<&str>,
    limit: usize,
) -> Result<String, RenderError> {
    let (first, shown): (usize, Vec<&str>) = match lines {
        Some((first, req_last)) => {
            let first = first as usize;
            let req_last = req_last as usize;
            if first == 0 || req_last < first {
                return Err(RenderError::Unchanged);
            }
            let want = (req_last - first).saturating_add(1).min(ROW_LIMIT + 1);
            let collected: Vec<&str> = text.lines().skip(first - 1).take(want).collect();
            if collected.is_empty() {
                return Err(RenderError::Unchanged);
            }
            if collected.len() > ROW_LIMIT {
                return Err(RenderError::RowLimit);
            }
            (first, collected)
        }
        None => {
            let collected: Vec<&str> = text.lines().take(ROW_LIMIT + 1).collect();
            if collected.len() > ROW_LIMIT {
                return Err(RenderError::RowLimit);
            }
            (1, collected)
        }
    };
    let last = first + shown.len() - 1;
    let mut header = String::new();
    escape(path, &mut header);
    if lines.is_some() {
        let _ = write!(header, " · lines {first}–{last}");
    }
    let mut out = String::new();
    open(&mut out, caption, &header);
    out.push_str(r#"<div class="ai-git-scroll"><table class="ai-git-lines"><tbody>"#);
    if out.len() > limit {
        return Err(RenderError::ViewLimit);
    }
    for (offset, line) in shown.into_iter().enumerate() {
        let _ = write!(
            out,
            r#"<tr><td class="ai-git-n">{}</td><td class="ai-git-t">"#,
            first + offset
        );
        if out.len() > limit || !escape_limited(line, &mut out, limit) {
            return Err(RenderError::ViewLimit);
        }
        out.push_str("</td></tr>");
        if out.len() > limit {
            return Err(RenderError::ViewLimit);
        }
    }
    out.push_str("</tbody></table></div></details>");
    if out.len() <= limit {
        Ok(out)
    } else {
        Err(RenderError::ViewLimit)
    }
}

/// Open a view of one file, summarised by the caption or its header.
fn open(out: &mut String, caption: Option<&str>, header: &str) {
    match caption {
        Some(caption) => {
            view(out, "ai-git", Some(caption));
            let _ = write!(out, r#"<div class="ai-git-head">{header}</div>"#);
        }
        None => {
            view(out, "ai-git ai-git-file", None);
            let _ = write!(out, "{header}</summary>");
        }
    }
}

/// Open a view's outer `<details open>`, left to right as code is in a page
/// of any direction, and its summary: a caption keeps its own direction,
/// and its class tells the stylesheet the markup in it is the author's.
/// The summary is closed here only for a caption.
fn view(out: &mut String, class: &str, caption: Option<&str>) {
    let _ = write!(out, r#"<details open dir="ltr" class="{class}"><summary"#);
    match caption {
        Some(caption) => {
            let _ = write!(
                out,
                r#" class="ai-git-caption" dir="auto">{caption}</summary>"#
            );
        }
        None => out.push('>'),
    }
}

/// A file's rows: hunk headers, then lines with their old and new numbers
/// and their sign as text. Returns [`RenderError::ViewLimit`] once `out` is
/// longer than `limit`.
fn table(out: &mut String, rows: &[Row], limit: usize) -> Result<(), RenderError> {
    if rows.is_empty() {
        return Ok(());
    }
    out.push_str(r#"<div class="ai-git-scroll"><table class="ai-git-lines"><tbody>"#);
    if out.len() > limit {
        return Err(RenderError::ViewLimit);
    }
    for row in rows {
        match row {
            Row::Hunk(text) | Row::Remark(text) => {
                let class = if matches!(row, Row::Hunk(_)) {
                    "ai-git-hunk"
                } else {
                    "ai-git-remark"
                };
                let _ = write!(out, r#"<tr class="{class}"><td colspan="4">"#);
                if out.len() > limit || !escape_limited(text, out, limit) {
                    return Err(RenderError::ViewLimit);
                }
                out.push_str("</td></tr>");
            }
            Row::Binary => {
                out.push_str(r#"<tr class="ai-git-remark"><td colspan="4">Binary file</td></tr>"#)
            }
            Row::Line {
                sign,
                old,
                new,
                text,
            } => {
                let class = match sign {
                    '+' => "ai-git-add",
                    '-' => "ai-git-remove",
                    _ => "ai-git-same",
                };
                let _ = write!(out, r#"<tr class="{class}"><td class="ai-git-n">"#);
                if let Some(n) = *old {
                    let _ = write!(out, "{n}");
                }
                out.push_str(r#"</td><td class="ai-git-n">"#);
                if let Some(n) = *new {
                    let _ = write!(out, "{n}");
                }
                let _ = write!(
                    out,
                    r#"</td><td class="ai-git-s">{sign}</td><td class="ai-git-t">"#
                );
                if out.len() > limit || !escape_limited(text, out, limit) {
                    return Err(RenderError::ViewLimit);
                }
                out.push_str("</td></tr>");
            }
        }
        if out.len() > limit {
            return Err(RenderError::ViewLimit);
        }
    }
    out.push_str("</tbody></table></div>");
    Ok(())
}

/// Append HTML-escaped `text` into `out`, copying plain spans in bulk and
/// returning `false` as soon as `out.len()` would exceed `limit`.
pub(super) fn escape_limited(text: &str, out: &mut String, limit: usize) -> bool {
    let mut span_start = 0usize;
    for (i, &b) in text.as_bytes().iter().enumerate() {
        let rep = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            b'\'' => "&#39;",
            // A literal CR would reach the page as a line break.
            b'\r' => "&#13;",
            _ => continue,
        };
        if i > span_start {
            let plain = &text[span_start..i];
            if out.len().saturating_add(plain.len()) > limit {
                return false;
            }
            out.push_str(plain);
        }
        if out.len().saturating_add(rep.len()) > limit {
            return false;
        }
        out.push_str(rep);
        span_start = i + 1;
    }
    if span_start < text.len() {
        let tail = &text[span_start..];
        if out.len().saturating_add(tail.len()) > limit {
            return false;
        }
        out.push_str(tail);
    }
    true
}

/// `text` as HTML text or an attribute value.
pub(crate) fn escape(text: &str, out: &mut String) {
    let _ = escape_limited(text, out, usize::MAX);
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANY: usize = usize::MAX;

    fn file(path: &str, rows: Vec<Row>) -> File {
        File {
            status: 'M',
            from: None,
            path: path.into(),
            rows,
        }
    }

    #[test]
    fn a_diff_shows_numbers_signs_and_escaped_text() {
        let rows = vec![
            Row::Hunk("@@ -1,2 +1,2 @@ fn <a>".into()),
            Row::Line {
                sign: ' ',
                old: Some(1),
                new: Some(1),
                text: "same".into(),
            },
            Row::Line {
                sign: '-',
                old: Some(2),
                new: None,
                text: "<script>alert('x')</script> & \"q\"".into(),
            },
            Row::Line {
                sign: '+',
                old: None,
                new: Some(2),
                text: "new".into(),
            },
            Row::Remark("\\ No newline at end of file".into()),
        ];
        let html = diff(&[file("src/<a>.rs", rows)], None, ANY).unwrap();
        assert!(html.starts_with(
            r#"<details open dir="ltr" class="ai-git ai-git-file"><summary>src/&lt;a&gt;.rs</summary>"#
        ));
        assert!(html.contains(r#"<td colspan="4">@@ -1,2 +1,2 @@ fn &lt;a&gt;</td>"#));
        assert!(html.contains(r#"<tr class="ai-git-same"><td class="ai-git-n">1</td><td class="ai-git-n">1</td><td class="ai-git-s"> </td><td class="ai-git-t">same</td></tr>"#));
        assert!(html.contains(r#"<tr class="ai-git-remove"><td class="ai-git-n">2</td><td class="ai-git-n"></td><td class="ai-git-s">-</td><td class="ai-git-t">&lt;script&gt;alert(&#39;x&#39;)&lt;/script&gt; &amp; &quot;q&quot;</td></tr>"#));
        assert!(html.contains(
            r#"<td class="ai-git-n"></td><td class="ai-git-n">2</td><td class="ai-git-s">+</td>"#
        ));
        assert!(html.contains("ai-git-remark"));
        assert!(!html.contains("<script"));
        // Past its limit, a view is not made.
        assert_eq!(
            diff(&[file("a.rs", vec![Row::Binary])], None, 100),
            Err(RenderError::ViewLimit)
        );
    }
}
