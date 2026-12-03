//! Static inline views for Git pointers and tagged JSON in Documents. Git
//! content comes from a local checkout; JSON comes from the Document itself.
//! Only a completed view replaces its block's content before serving.

use std::{
    collections::HashMap,
    mem::size_of,
    path::PathBuf,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

pub mod checkout;
pub mod git;
mod json;
pub mod pointer;
pub mod render;

use checkout::Checkout;
use pointer::Pointer;

/// The most view HTML added to one page; later pointers stay as authored.
const VIEW_LIMIT: usize = 32 * 1024 * 1024;
/// The most memory the session's answers may hold. Commits never change, so
/// an answer is kept until the cache is full, and then all are dropped.
const CACHE_LIMIT: usize = 64 * 1024 * 1024;

/// When the work for a page stops: at its deadline, or as soon as the page
/// is no longer wanted.
#[derive(Clone, Debug)]
pub struct Until {
    at: Instant,
    cancelled: Arc<AtomicBool>,
}

impl Until {
    /// Until `at`, unless cancelled first.
    pub fn new(at: Instant) -> Self {
        Self {
            at,
            cancelled: Default::default(),
        }
    }

    /// Stop the work, and all work bounded by a clone, at its next check.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    /// Whether the work must stop now.
    pub fn passed(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed) || Instant::now() >= self.at
    }

    /// The deadline.
    pub fn at(&self) -> Instant {
        self.at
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

/// Search candidate starts in bounded chunks, with the rest of the page
/// available to the predicate for a marker that straddles a chunk boundary.
fn may_contain(
    html: &str,
    until: &Until,
    first: impl Fn(u8) -> bool,
    matches: impl Fn(&[u8]) -> bool,
) -> bool {
    const CHUNK: usize = 256 * 1024;
    let bytes = html.as_bytes();
    for (index, chunk) in bytes.chunks(CHUNK).enumerate() {
        if until.passed() {
            return false;
        }
        for (offset, &byte) in chunk.iter().enumerate() {
            if first(byte) && matches(&bytes[index * CHUNK + offset..]) {
                return true;
            }
        }
    }
    false
}

fn may_contain_figure(html: &str, until: &Until) -> bool {
    may_contain(
        html,
        until,
        |b| b == b'<',
        |tail| {
            tail.get(..7)
                .is_some_and(|name| name.eq_ignore_ascii_case(b"<figure"))
                && matches!(
                    tail.get(7),
                    Some(b'\t' | b'\n' | b'\x0c' | b'\r' | b' ' | b'/' | b'>')
                )
        },
    )
}

fn may_contain_json(html: &str, until: &Until) -> bool {
    const MARKER: &[u8] = b"data-backbone-json";
    may_contain(
        html,
        until,
        |b| matches!(b, b'd' | b'D'),
        |tail| {
            tail.get(..MARKER.len())
                .is_some_and(|name| name.eq_ignore_ascii_case(MARKER))
        },
    )
}

/// Replace readable Git pointers and tagged JSON blocks, returning `None`
/// for an unchanged page. Git uses the workspace and agent `folders`. The
/// shared deadline and cancellation bound the work. Call this off the UI thread.
pub fn transform(html: &str, folders: &[PathBuf], until: &Until) -> Option<String> {
    let include_json = may_contain_json(html, until);
    if !include_json && !may_contain_figure(html, until) {
        return None;
    }
    let found = pointer::scan(html, until, include_json);
    let mut views = Vec::new();
    let mut added = 0;
    let checkouts = if found.pointers.is_empty() {
        Vec::new()
    } else {
        checkout::checkouts(folders, until)
    };
    for found in found.pointers {
        let Some(read) = answer(&found.pointer, &checkouts, until) else {
            continue;
        };
        let caption = found.caption.map(|range| &html[range]);
        let room = VIEW_LIMIT - added;
        let view = match (&found.pointer, &*read) {
            (Pointer::Diff { .. }, Read::Diff(files)) => render::diff(files, caption, room),
            (Pointer::Code { path, lines, .. }, Read::Code(text)) => {
                render::code(path, text, *lines, caption, room)
            }
            _ => None,
        };
        let Some(view) = view else { continue };
        added += view.len();
        views.push((found.content, view));
    }
    let mut room = (VIEW_LIMIT - added).min(json::VIEW_LIMIT);
    for (range, text) in found.json {
        if let Some(view) = json::render(&text, room, until) {
            room -= view.len();
            views.push((range, view));
        }
    }
    views.sort_unstable_by_key(|(range, _)| range.start);
    (!views.is_empty()).then(|| pointer::splice(html, &views))
}

/// What the first checkout of the pointer's repository with its commits
/// answers. An answer that checkout gave before is taken from the cache.
fn answer(pointer: &Pointer, checkouts: &[Checkout], until: &Until) -> Option<Arc<Read>> {
    let commits: Vec<&str> = match pointer {
        Pointer::Diff { base, head, .. } => vec![base, head],
        Pointer::Code { commit, .. } => vec![commit],
    };
    let cache = || CACHE.lock().unwrap_or_else(|error| error.into_inner());
    for checkout in checkouts
        .iter()
        .filter(|checkout| checkout.is(pointer.repo()))
    {
        // Even a cached answer needs the commits here now: the folder may
        // hold another clone since.
        let top = checkout.top();
        if !commits
            .iter()
            .all(|commit| git::has_commit(top, commit, until))
        {
            continue;
        }
        let key = (checkout.common().to_owned(), Question::of(pointer));
        if let Some(read) = cache().0.get(&key).cloned() {
            return Some(read);
        }
        let read = Arc::new(match pointer {
            Pointer::Diff {
                base, head, paths, ..
            } => Read::Diff(git::diff(top, base, head, paths.as_deref(), until)?),
            Pointer::Code { commit, path, .. } => Read::Code(git::file(top, commit, path, until)?),
        });
        remember(&mut cache(), key, read.clone());
        return Some(read);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::git::tests::{git, repository};
    use super::*;
    use std::time::Duration;

    /// Far enough off that a loaded machine running every test at once
    /// still finishes the largest page well before it.
    fn later() -> Until {
        Until::new(Instant::now() + Duration::from_secs(120))
    }

    #[test]
    fn pointers_are_replaced_by_views_and_nothing_else_changes() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("checkout");
        std::fs::create_dir(&dir).unwrap();
        let (first, second) = repository(&dir, "https://github.com/Owner/Name.git");
        let before = "<!doctype html><script>let a = 1;</script><p>Intro</p>";
        let html = format!(
            r#"{before}<figure data-backbone-diff="1" data-repo="owner/name" data-base="{first}" data-head="{second}" data-paths='["a.txt"]'><figcaption>The <b>fix</b></figcaption></figure><figure data-backbone-code="1" data-repo="owner/name" data-commit="{second}" data-path="a.txt" data-lines="2"></figure><p>End</p>"#
        );
        let folders = [
            root.path().join("missing"),
            dir.join("sub-folder-that-is-absent"),
            dir.clone(),
        ];
        let out = transform(&html, &folders, &later()).unwrap();
        assert!(out.starts_with(&format!("{before}<figure data-backbone-diff=")));
        assert!(out.ends_with("</figure><p>End</p>"));
        assert!(out.contains(
            r#"<details open dir="ltr" class="ai-git"><summary class="ai-git-caption" dir="auto">The <b>fix</b></summary><div class="ai-git-head">a.txt</div><div class="ai-git-scroll">"#
        ));
        assert!(out.contains(r#"<td class="ai-git-s">+</td><td class="ai-git-t">TWO</td>"#));
        assert!(out.contains("<summary>a.txt · lines 2–2</summary>"));
        assert!(!out.contains("<figcaption>"));
        // No script is added: the page's own is still the only one.
        assert_eq!(out.matches("<script").count(), 1);
        let block = "<pre data-backbone-json=1>[123]</pre>";
        let json = transform(block, &[], &later()).unwrap();
        assert_eq!(
            transform(&format!("{block}{html}{block}"), &folders, &later()),
            Some(format!("{json}{out}{json}"))
        );
        // An answer is kept: with the file's contents gone from the checkout,
        // only the cache can give the same page again. But only a checkout
        // at hand with the commits gives it.
        for blob in [format!("{first}:a.txt"), format!("{second}:a.txt")] {
            let id = git(&dir, &["rev-parse", &blob]);
            std::fs::remove_file(dir.join(".git/objects").join(&id[..2]).join(&id[2..])).unwrap();
        }
        assert_eq!(transform(&html, &folders, &later()).as_ref(), Some(&out));
        assert_eq!(transform(&html, &[], &later()), None);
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
        assert_eq!(transform(&html, &folders, &later()), None);
    }

    #[test]
    fn closing_an_ancestor_of_an_unclosed_pre_spares_later_views() {
        let root = tempfile::tempdir().unwrap();
        let (_, head) = repository(root.path(), "https://github.com/owner/name");
        let figure = format!(
            r#"<figure data-backbone-code=1 data-repo="owner/name" data-commit="{head}" data-path="a.txt"></figure>"#
        );
        let pre = "<pre data-backbone-json=1>[]</pre>";
        let folders = [root.path().to_owned()];
        let siblings = format!("{pre}{figure}");
        let expected = transform(&siblings, &folders, &later()).unwrap();
        assert!(expected.contains("ai-json") && expected.contains("ai-git"));
        // The first </section> closes a child. The stray </aside> closes
        // nothing. Nested views are still part of the authored fallback.
        let malformed = format!(
            "<section><pre data-backbone-json=1>bad<section></section></aside>{siblings}</section>"
        );
        assert_eq!(
            transform(&format!("{malformed}{siblings}"), &folders, &later()),
            Some(format!("{malformed}{expected}"))
        );
        for foreign in ["svg", "math"] {
            // The reader excludes views inside the authored SVG/MathML block,
            // including a pre that a browser would process back in HTML.
            let inside = format!("<{foreign}><section>{siblings}</section></aside>{siblings}");
            for (boundary, tail) in [("</pre>", "</section>"), ("</section>", "")] {
                let malformed = format!("<section><pre data-backbone-json=1>{inside}{boundary}");
                assert_eq!(
                    transform(&format!("{malformed}{siblings}{tail}"), &folders, &later()),
                    Some(format!("{malformed}{expected}{tail}")),
                    "{foreign} {boundary}"
                );
            }
            // Neither stray close ends the authored foreign block.
            let other = if foreign == "svg" { "math" } else { "svg" };
            let excluded =
                format!("<{foreign}></{other}></pre></figure>{siblings}{siblings}</{foreign}>");
            assert_eq!(
                transform(&format!("{excluded}{siblings}"), &folders, &later()),
                Some(format!("{excluded}{expected}"))
            );
        }
    }

    #[test]
    fn raw_text_after_foreign_content_keeps_its_authored_bytes() {
        let pre = "<pre data-backbone-json=1>[1]</pre>";
        let view = transform(pre, &[], &later()).unwrap();
        for (foreign, transition, close) in [
            ("svg", "<p>x</p>", ""),
            ("math", "<p>x</p>", ""),
            ("svg", "<foreignObject>", "</foreignObject>"),
            ("math", "<mtext>", "</mtext>"),
        ] {
            for raw in ["script", "textarea"] {
                let region = format!(
                    r#"<{foreign}>{transition}<{raw}>let a = "</{foreign}>{pre}";</{raw}>{close}</{foreign}>"#
                );
                assert_eq!(
                    transform(&format!("{region}{pre}"), &[], &later()),
                    Some(format!("{region}{view}")),
                    "{region}"
                );
            }
        }
    }

    #[test]
    fn a_scoped_out_end_tag_keeps_foreign_figures_as_authored() {
        let root = tempfile::tempdir().unwrap();
        let (_, head) = repository(root.path(), "https://github.com/owner/name");
        let figure = format!(
            r#"<figure data-backbone-code=1 data-repo="owner/name" data-commit="{head}" data-path="a.txt"></figure>"#
        );
        let folders = [root.path().to_owned()];
        let siblings = format!("<pre data-backbone-json=1>[]</pre>{figure}");
        let views = transform(&siblings, &folders, &later()).unwrap();
        assert!(views.contains("ai-json") && views.contains("ai-git"));
        for (before, after) in [
            (
                "<section><svg><foreignObject></section></foreignObject>",
                "</svg></section>",
            ),
            (
                "<section><table><tr><td><svg></section>",
                "</svg></td></tr></table></section>",
            ),
        ] {
            let region = format!("{before}{figure}{after}");
            assert_eq!(
                transform(&format!("{region}{siblings}"), &folders, &later()),
                Some(format!("{region}{views}")),
                "{region}"
            );
        }
    }

    #[test]
    fn table_ends_close_omitted_cells_and_rows_before_later_views() {
        let pre = r#"<pre data-backbone-json="1">[1]</pre>"#;
        let view = transform(pre, &[], &later()).unwrap();
        for table in [
            "<table><tr><td>cell</table>",
            "<table><thead><tr><th>cell</tr></thead></table>",
            "<table><tbody><tr><td>cell</tbody></table>",
        ] {
            let fallback = format!(r#"<section>{table}<pre data-backbone-json="1">bad</section>"#);
            assert_eq!(
                transform(&format!("{fallback}{pre}"), &[], &later()),
                Some(format!("{fallback}{view}"))
            );
        }
    }

    #[test]
    fn closing_a_foreign_subtree_restores_the_parent_text_mode() {
        let pre = "<pre data-backbone-json=1>[1]</pre>";
        let view = transform(pre, &[], &later()).unwrap();
        for region in [
            "<svg><foreignObject><svg><p>x</p></svg></foreignObject><style/></svg>".to_owned(),
            "<math><mtext><svg><p>x</p></svg></mtext><style/></math>".to_owned(),
            format!("<svg><p>x</p><svg><p>y</p></svg><textarea></svg>{pre}</textarea></svg>"),
        ] {
            assert_eq!(
                transform(&format!("{region}{pre}"), &[], &later()),
                Some(format!("{region}{view}")),
                "{region}"
            );
        }
    }

    #[test]
    fn foreign_text_modes_respect_the_namespace_and_annotation_encoding() {
        let pre = "<pre data-backbone-json=1>[1]</pre>";
        let view = transform(pre, &[], &later()).unwrap();
        for (root, element, attrs) in [
            (
                "math",
                "annotation-xml",
                " encoding='application/mathml-content+xml'",
            ),
            ("math", "annotation-xml", ""),
            ("svg", "annotation-xml", " encoding='text/html'"),
            ("math", "foreignObject", ""),
            ("svg", "mtext", ""),
        ] {
            let region = format!("<{root}><{element}{attrs}><style/></{element}></{root}>");
            assert_eq!(
                transform(&format!("{region}{pre}"), &[], &later()),
                Some(format!("{region}{view}")),
                "{region}"
            );
        }
        for encoding in ["TEXT/Html", "Application/XHTML+XML"] {
            let region = format!(
                "<math><annotation-xml encoding='{encoding}'><textarea></annotation-xml></math>{pre}</textarea></annotation-xml></math>"
            );
            assert_eq!(
                transform(&format!("{region}{pre}"), &[], &later()),
                Some(format!("{region}{view}")),
                "{region}"
            );
        }
    }

    #[test]
    fn json_tree_decodes_html_and_preserves_keys_numbers_and_depth() {
        let start = "<p>é</p><PRE title='a>b' DATA-BACKBONE-JSON=&#49;>";
        let end = "</PRE ><p>after</p>";
        let content = r#"{"z":1.2300E+004,"a":[{"&lt;x&gt;":"&amp;lt;"}],"z":-0,"\u0061":123456789012345678901234567890}"#;
        let html = transform(&format!("{start}{content}{end}"), &[], &later()).unwrap();
        assert!(html.starts_with(start) && html.ends_with(end));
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
            assert!(
                transform(&format!("{start}{raw}{end}"), &[], &later())
                    .unwrap()
                    .contains(expected)
            );
        }
    }

    #[test]
    fn only_complete_text_blocks_in_html_are_replaced() {
        let good = "<pre data-backbone-json=1>[]</pre>";
        let mut skipped = String::new();
        for (open, close) in [
            ("<!--", "-->"),
            ("<script>", "</script>"),
            ("<style>", "</style>"),
            ("<textarea>", "</textarea>"),
            ("<title>", "</title>"),
            ("<svg>", "</svg>"),
            ("<math>", "</math>"),
            ("<p title='", "'>"),
            ("<pre data-backbone-json=1>", "</pre>"),
        ] {
            skipped.push_str(&format!("{open}{good}{close}"));
        }
        for content in [
            "[1,]",
            "true false",
            "1<!-- -->",
            "<code>1</code>",
            "1\0",
            "&quot;line\nbreak&quot;",
        ] {
            skipped.push_str(&format!("<pre data-backbone-json=1>{content}</pre>"));
        }
        skipped.push_str("<pre data-backbone-json=0>1</pre><pre>1</pre>");
        let tail = "<pre data-backbone-json=1>1";
        let expected = transform(good, &[], &later()).unwrap();
        assert_eq!(
            transform(&format!("{skipped}{good}{tail}"), &[], &later()),
            Some(format!("{skipped}{expected}{tail}"))
        );
    }

    #[test]
    fn json_bounds_leave_whole_blocks_as_authored() {
        let block = |s: &str| format!("<pre data-backbone-json=1>{s}</pre>");
        let good = block("1");
        let bad = block("not JSON");
        let prefix = bad.repeat(json::BLOCK_LIMIT - 1);
        let view = transform(&good, &[], &later()).unwrap();
        assert_eq!(
            transform(&format!("{prefix}{good}{good}"), &[], &later()),
            Some(format!("{prefix}{view}{good}"))
        );
        let too_deep = format!("{}null{}", "[".repeat(65), "]".repeat(65));
        // The authored entity bytes alone exceed the source limit.
        let too_large = format!(r#""{}""#, "&amp;".repeat(json::SOURCE_LIMIT / 5 + 1));
        for invalid in [too_large, too_deep] {
            let skipped = block(&invalid);
            assert_eq!(
                transform(&format!("{skipped}{good}"), &[], &later()),
                Some(format!("{skipped}{view}"))
            );
        }
        let scalar = r#""<>&""#;
        let fits = json::render(scalar, 1024, &later()).unwrap();
        assert_eq!(
            json::render(scalar, fits.len(), &later()),
            Some(fits.clone())
        );
        assert_eq!(json::render(scalar, fits.len() - 1, &later()), None);
        let cancelled = later();
        cancelled.cancel();
        assert_eq!(transform(&good, &[], &cancelled), None);
        assert_eq!(json::render(scalar, 1024, &cancelled), None);
    }

    #[test]
    fn json_views_share_their_page_allowance() {
        // Each apostrophe is five bytes when escaped in the view. The page
        // itself fits in 2 MiB, while all nine views together exceed 8 MiB.
        let block = format!(
            r#"<pre data-backbone-json=1>"{}"</pre>"#,
            "'".repeat(200_000)
        );
        let small = "<pre data-backbone-json=1>null</pre>";
        let small_view = transform(small, &[], &later()).unwrap();
        let until = Until::new(Instant::now() + Duration::from_secs(30));
        let out = transform(&format!("{}{small}", block.repeat(9)), &[], &until).unwrap();
        assert_eq!(out.matches(r#"class="ai-json""#).count(), 9);
        assert!(out.ends_with(&format!("{block}{small_view}")));
    }

    #[test]
    fn cancelling_stops_a_running_transform() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("checkout");
        std::fs::create_dir(&dir).unwrap();
        let (_, second) = repository(&dir, "git@github.com:owner/name.git");
        // Git waits on this configuration file until it is stopped.
        let fifo = root.path().join("fifo");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        assert!(made.unwrap().success());
        git(&dir, &["config", "include.path", fifo.to_str().unwrap()]);
        let html = format!(
            r#"<figure data-backbone-code="1" data-repo="owner/name" data-commit="{second}" data-path="a.txt"></figure>"#
        );
        let until = later();
        let cancel = until.clone();
        let started = Instant::now();
        let stopper = std::thread::spawn(move || {
            use std::os::unix::fs::OpenOptionsExt;
            // A writer can open the file without waiting only once Git has
            // it open to read: Git is running and waiting on it.
            let opened = Instant::now();
            let writer = loop {
                let open = std::fs::OpenOptions::new()
                    .write(true)
                    .custom_flags(libc::O_NONBLOCK)
                    .open(&fifo);
                match open {
                    Ok(writer) => break writer,
                    Err(_) if opened.elapsed() < Duration::from_secs(5) => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("Git never read the file: {error}"),
                }
            };
            cancel.cancel();
            // Held open, so Git is still waiting when it is stopped.
            writer
        });
        assert_eq!(transform(&html, &[dir], &until), None);
        // Well before the 3 s a single command may take.
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(stopper.join().unwrap());
    }

    #[test]
    fn an_answer_stored_twice_is_charged_once() {
        let mut cache = (Answers::new(), 0);
        let question = Question::File {
            commit: "0".repeat(40),
            path: "a.txt".into(),
        };
        let key = (PathBuf::from("/clone/.git"), question);
        let read = || Arc::new(Read::Code("text".into()));
        remember(&mut cache, key.clone(), read());
        let once = cache.1;
        remember(&mut cache, key, read());
        assert_eq!((cache.0.len(), cache.1), (1, once));
    }

    #[test]
    fn excerpts_of_one_file_share_one_read() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("checkout");
        std::fs::create_dir(&dir).unwrap();
        let (_, second) = repository(&dir, "https://github.com/owner/name");
        let excerpt = |repo: &str, lines: &str| {
            format!(
                r#"<figure data-backbone-code="1" data-repo="{repo}" data-commit="{second}" data-path="a.txt" data-lines="{lines}"></figure>"#
            )
        };
        let folders = std::slice::from_ref(&dir);
        let out = transform(&excerpt("owner/name", "1"), folders, &later()).unwrap();
        assert!(out.contains("lines 1–1"));
        // With the file's contents gone from the checkout, only the first
        // excerpt's read can give the second, under another case of the name.
        let blob = git(&dir, &["rev-parse", &format!("{second}:a.txt")]);
        let object = dir.join(".git/objects").join(&blob[..2]).join(&blob[2..]);
        std::fs::remove_file(object).unwrap();
        let out = transform(&excerpt("Owner/Name", "2-3"), folders, &later()).unwrap();
        assert!(out.contains("lines 2–3"));
        let clone = checkout::checkouts(&[dir], &later())[0].common().to_owned();
        let cache = CACHE.lock().unwrap_or_else(|error| error.into_inner());
        assert_eq!(
            cache
                .0
                .keys()
                .filter(|(common, _)| *common == clone)
                .count(),
            1
        );
    }

    #[test]
    fn a_pointer_git_cannot_answer_stays_as_authored() {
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
                r#"<figure data-backbone-code="1" data-repo="{repo}" data-commit="{commit}" data-path="a.txt"></figure>"#
            )
        };
        let folders = [dir.clone()];
        for html in [
            // No checkout of that repository, or the commit is not in it.
            pointer("owner/elsewhere", &second),
            pointer("owner/name", &"f".repeat(40)),
            // Not a pointer.
            pointer("owner/name", &second[..12]),
            "<p>No pointers</p>".to_owned(),
        ] {
            assert_eq!(transform(&html, &folders, &later()), None, "{html}");
        }
        assert!(transform(&pointer("owner/name", &second), &folders, &later()).is_some());
    }

    #[test]
    fn json_precheck_skips_plain_code_and_finds_a_split_mixed_case_marker() {
        let until = later();
        assert!(!may_contain_json(
            "<pre><code>discuss data here</code></pre>",
            &until
        ));
        let mut html = "<pre ".to_string();
        html.push_str(&" ".repeat(256 * 1024 - html.len() - 5));
        html.push_str("DaTa-BacKbOnE-JsOn=1>0</pre>");
        assert!(may_contain_json(&html, &until));
        assert!(transform(&html, &[], &until).is_some());
        until.cancel();
        assert!(!may_contain_json(&html, &until));
    }

    #[test]
    fn figure_precheck_matches_html5_tag_boundaries_and_deadline() {
        let until = later();
        assert!(!may_contain_figure(
            "<p>plain</p><figures></figures><fig>",
            &until
        ));
        assert!(may_contain_figure("<figure>", &until));
        assert!(may_contain_figure(
            "<FiGuRe data-backbone-code=\"1\">",
            &until
        ));
        assert!(may_contain_figure("<FIGURE\tclass=x>", &until));
        assert!(may_contain_figure("<figure\n>", &until));
        assert!(may_contain_figure("<figure\x0c>", &until));
        assert!(may_contain_figure("<figure\r>", &until));
        assert!(may_contain_figure("<figure/>", &until));
        assert!(may_contain_figure("<!-- <figure> -->", &until));
        assert!(!may_contain_figure("<figure", &until));

        let cancelled = later();
        cancelled.cancel();
        assert!(!may_contain_figure("<figure>", &cancelled));

        // A `<figure>` straddling the 256 KiB chunk boundary must still match.
        let mut boundary = "a".repeat(256 * 1024 - 3);
        boundary.push_str("<figure>");
        assert!(may_contain_figure(&boundary, &until));
    }
}
