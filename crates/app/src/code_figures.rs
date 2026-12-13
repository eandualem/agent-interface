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

mod checkout;
pub(crate) mod git;
#[cfg(test)]
pub(crate) use git::tests::repository;
mod json;
mod pointer;
mod render;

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Markers {
    json: bool,
    pointer: bool,
    /// Byte offset immediately after the last `data-agent-interface-{json,code,diff}`
    /// marker, so `pointer::scan` can stop once all open blocks close past it.
    last_end: usize,
}

/// Single-pass `memchr`-accelerated ASCII case-insensitive precheck for
/// `data-agent-interface-json`, `data-agent-interface-code`, and `data-agent-interface-diff`.
/// Ordinary `<figure>` elements without a pointer attribute bypass `html5ever`.
fn scan_markers(html: &str, until: &Until) -> Markers {
    const CHUNK: usize = 256 * 1024;
    const PREFIX: &[u8] = b"data-agent-interface-"; // 'f'/'F' is at index 16.
    const F_OFFSET: usize = 16;
    const KIND_OFFSET: usize = PREFIX.len() - F_OFFSET; // 5
    const TAIL_NEEDED: usize = KIND_OFFSET + 4; // 9

    let bytes = html.as_bytes();
    let mut markers = Markers::default();
    for (index, chunk) in bytes.chunks(CHUNK).enumerate() {
        if until.passed() {
            return Markers::default();
        }
        let base = index * CHUNK;
        for offset in memchr::memchr2_iter(b'f', b'F', chunk) {
            let pos = base + offset;
            if pos < F_OFFSET || pos + TAIL_NEEDED > bytes.len() {
                continue;
            }
            if !bytes[pos - F_OFFSET..pos + KIND_OFFSET].eq_ignore_ascii_case(PREFIX) {
                continue;
            }
            let kind = &bytes[pos + KIND_OFFSET..pos + TAIL_NEEDED];
            if kind.eq_ignore_ascii_case(b"json") {
                markers.json = true;
                markers.last_end = pos + TAIL_NEEDED;
            } else if kind.eq_ignore_ascii_case(b"code") || kind.eq_ignore_ascii_case(b"diff") {
                markers.pointer = true;
                markers.last_end = pos + TAIL_NEEDED;
            }
        }
    }
    markers
}

/// Replace readable Git pointers and tagged JSON blocks, returning `None`
/// for an unchanged page. Git uses the workspace and agent `folders`. The
/// shared deadline and cancellation bound the work. Call this off the UI thread.
pub fn transform(html: &str, folders: &[PathBuf], until: &Until) -> Option<String> {
    let markers = scan_markers(html, until);
    if !markers.json && !markers.pointer {
        return None;
    }
    let found = pointer::scan(html, until, markers.json, markers.last_end);
    let mut views = Vec::new();
    let mut added = 0;
    let checkouts = if found.pointers.is_empty() {
        Vec::new()
    } else {
        checkout::checkouts(folders, until)
    };
    let mut commit_probes: HashMap<PathBuf, HashMap<String, bool>> = HashMap::new();
    for item in &found.pointers {
        let Some(read) = answer(
            &item.pointer,
            &found.pointers,
            &checkouts,
            &mut commit_probes,
            until,
        ) else {
            continue;
        };
        let caption = item.caption.clone().map(|range| &html[range]);
        let room = VIEW_LIMIT - added;
        let view = match (&item.pointer, &*read) {
            (Pointer::Diff { .. }, Read::Diff(files)) => render::diff(files, caption, room),
            (Pointer::Code { path, lines, .. }, Read::Code(text)) => {
                render::code(path, text, *lines, caption, room)
            }
            _ => None,
        };
        let Some(view) = view else { continue };
        added += view.len();
        views.push((item.content.clone(), view));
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
/// Commit presence is batch-checked lazily once per eligible checkout per
/// `transform` call, preserving checkout order and repo-replacement checks.
fn answer(
    pointer: &Pointer,
    all_pointers: &[pointer::Found],
    checkouts: &[Checkout],
    commit_probes: &mut HashMap<PathBuf, HashMap<String, bool>>,
    until: &Until,
) -> Option<Arc<Read>> {
    if until.passed() {
        return None;
    }
    let commits: [&str; 2] = match pointer {
        Pointer::Diff { base, head, .. } => [base.as_str(), head.as_str()],
        Pointer::Code { commit, .. } => [commit.as_str(), commit.as_str()],
    };
    let commit_count = match pointer {
        Pointer::Diff { .. } => 2,
        Pointer::Code { .. } => 1,
    };
    let cache = || CACHE.lock().unwrap_or_else(|error| error.into_inner());
    for checkout in checkouts
        .iter()
        .filter(|checkout| checkout.is(pointer.repo()))
    {
        // Even a cached answer needs the commits here now: the folder may
        // hold another clone since. Batch-check all commits needed by this
        // transform for this checkout in one `git cat-file --batch-check`.
        let top = checkout.top();
        let known = commit_probes.entry(top.to_path_buf()).or_insert_with(|| {
            let mut unique: Vec<&str> = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for candidate in all_pointers {
                if !checkout.is(candidate.pointer.repo()) {
                    continue;
                }
                match &candidate.pointer {
                    Pointer::Diff { base, head, .. } => {
                        if seen.insert(base.as_str()) {
                            unique.push(base.as_str());
                        }
                        if seen.insert(head.as_str()) {
                            unique.push(head.as_str());
                        }
                    }
                    Pointer::Code { commit, .. } => {
                        if seen.insert(commit.as_str()) {
                            unique.push(commit.as_str());
                        }
                    }
                }
            }
            let Some(results) = git::has_commits(top, &unique, until) else {
                return HashMap::new();
            };
            unique
                .into_iter()
                .zip(results)
                .map(|(commit, present)| (commit.to_owned(), present))
                .collect()
        });
        if !commits[..commit_count]
            .iter()
            .all(|commit| known.get(*commit).copied().unwrap_or(false))
        {
            continue;
        }
        if until.passed() {
            return None;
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
            r#"{before}<figure data-agent-interface-diff="1" data-repo="owner/name" data-base="{first}" data-head="{second}" data-paths='["a.txt"]'><figcaption>The <b>fix</b></figcaption></figure><figure data-agent-interface-code="1" data-repo="owner/name" data-commit="{second}" data-path="a.txt" data-lines="2"></figure><p>End</p>"#
        );
        let folders = [
            root.path().join("missing"),
            dir.join("sub-folder-that-is-absent"),
            dir.clone(),
        ];
        let out = transform(&html, &folders, &later()).unwrap();
        assert!(out.starts_with(&format!("{before}<figure data-agent-interface-diff=")));
        assert!(out.ends_with("</figure><p>End</p>"));
        assert!(out.contains(
            r#"<details open dir="ltr" class="ai-git"><summary class="ai-git-caption" dir="auto">The <b>fix</b></summary><div class="ai-git-head">a.txt</div><div class="ai-git-scroll">"#
        ));
        assert!(out.contains(r#"<td class="ai-git-s">+</td><td class="ai-git-t">TWO</td>"#));
        assert!(out.contains("<summary>a.txt · lines 2–2</summary>"));
        assert!(!out.contains("<figcaption>"));
        // No script is added: the page's own is still the only one.
        assert_eq!(out.matches("<script").count(), 1);
        let block = "<pre data-agent-interface-json=1>[123]</pre>";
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
    fn json_tree_decodes_html_and_preserves_keys_numbers_and_depth() {
        let start = "<p>é</p><PRE title='a>b' DATA-AGENT-INTERFACE-JSON=&#49;>";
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
                r#"<figure data-agent-interface-code="1" data-repo="{repo}" data-commit="{commit}" data-path="a.txt"></figure>"#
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
}
