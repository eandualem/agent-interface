//! Local, immutable HTML artifacts. Publishing needs no GUI, tmux or daemon.

use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// Maximum UTF-8 HTML document size, including inline assets.
pub const HTML_LIMIT: usize = 4 * 1024 * 1024;
const META_LIMIT: usize = 8192;
const CATALOG_LIMIT: usize = 200;

/// An artifact's retained metadata. The body is a sibling `index.html` file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// Opaque publication ID.
    pub id: String,
    /// Human-readable title.
    pub title: String,
    /// Author-supplied attribution, not an authenticated identity.
    pub author: String,
    /// Publication time in Unix milliseconds.
    pub created_ms: u64,
}

/// The newest retained artifact metadata, bounded independently of HTML bodies.
#[derive(Default, PartialEq, Eq)]
pub struct Catalog {
    /// Available documents, newest first.
    pub entries: Vec<Entry>,
    /// Whether the catalog exceeded the number displayed.
    pub more: bool,
    /// Files that could not be read as artifact metadata.
    pub unreadable: usize,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn root(directory: Option<&Path>) -> io::Result<PathBuf> {
    crate::library::location::library_location(directory)
        .map(|path| path.join("artifacts"))
        .map_err(|error| invalid(&error.to_string()))
}

fn read_bounded(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Err(invalid(
            "Expected a regular file within the artifact size limit.",
        ));
    }
    let mut data = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut data)?;
    if data.len() > limit {
        return Err(invalid("Artifact exceeds the size limit."));
    }
    Ok(data)
}

fn valid_id(id: &str) -> bool {
    id.len() == 36 && uuid::Uuid::parse_str(id).is_ok()
}

fn valid_label(text: &str, limit: usize) -> bool {
    !text.trim().is_empty() && text.chars().count() <= limit && !text.chars().any(char::is_control)
}

/// Copy a self-contained HTML file into the selected library atomically.
/// The document can use inline CSS, JavaScript, SVG, canvas and data URLs.
pub fn publish(
    directory: Option<&Path>,
    file: &Path,
    title: &str,
    author: &str,
) -> io::Result<Entry> {
    if !valid_label(title, 200) || !valid_label(author, 100) {
        return Err(invalid(
            "Use a nonempty title (up to 200 characters) and author (up to 100), without control characters.",
        ));
    }
    let bytes = read_bounded(file, HTML_LIMIT)?;
    std::str::from_utf8(&bytes).map_err(|_| invalid("HTML must be UTF-8."))?;
    if bytes.is_empty() {
        return Err(invalid("HTML is empty."));
    }
    let root = root(directory)?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&root)?;
    let entry = Entry {
        id: uuid::Uuid::new_v4().to_string(),
        title: title.into(),
        author: author.into(),
        created_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64,
    };
    let staged = tempfile::Builder::new()
        .prefix(".publish-")
        .tempdir_in(&root)?;
    for (name, data) in [
        ("index.html", bytes),
        ("metadata.json", serde_json::to_vec(&entry)?),
    ] {
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(staged.path().join(name))?;
        file.write_all(&data)?;
        file.sync_all()?;
    }
    fs::rename(staged.path(), root.join(&entry.id))?;
    Ok(entry)
}

#[derive(Debug)]
struct TopEntry(Entry);

impl PartialEq for TopEntry {
    fn eq(&self, other: &Self) -> bool {
        self.0.created_ms == other.0.created_ms && self.0.id == other.0.id
    }
}

impl Eq for TopEntry {}

impl Ord for TopEntry {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0
            .created_ms
            .cmp(&other.0.created_ms)
            .then_with(|| self.0.id.cmp(&other.0.id))
    }
}

impl PartialOrd for TopEntry {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

struct TopCatalog {
    heap: std::collections::BinaryHeap<std::cmp::Reverse<TopEntry>>,
    more: bool,
}

impl TopCatalog {
    fn new() -> Self {
        Self {
            heap: std::collections::BinaryHeap::with_capacity(CATALOG_LIMIT),
            more: false,
        }
    }

    fn push(&mut self, entry: Entry) {
        if self.heap.len() < CATALOG_LIMIT {
            self.heap.push(std::cmp::Reverse(TopEntry(entry)));
            return;
        }
        self.more = true;
        if let Some(mut smallest) = self.heap.peek_mut()
            && (entry.created_ms, entry.id.as_str())
                > (smallest.0.0.created_ms, smallest.0.0.id.as_str())
        {
            smallest.0 = TopEntry(entry);
        }
    }

    fn finish(self, unreadable: usize) -> Catalog {
        let mut entries: Vec<Entry> = self
            .heap
            .into_iter()
            .map(|std::cmp::Reverse(TopEntry(entry))| entry)
            .collect();
        entries.sort_by(|a, b| b.created_ms.cmp(&a.created_ms).then(b.id.cmp(&a.id)));
        Catalog {
            entries,
            more: self.more,
            unreadable,
        }
    }
}

/// Read metadata only. Missing storage is an empty catalog, never initialized.
pub fn catalog(directory: Option<&Path>) -> io::Result<Catalog> {
    let root = root(directory)?;
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Catalog::default()),
        Err(error) => return Err(error),
    };
    let mut top = TopCatalog::new();
    let mut unreadable = 0usize;
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str().filter(|id| valid_id(id)) else {
            continue;
        };
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let meta = read_bounded(&entry.path().join("metadata.json"), META_LIMIT)
            .and_then(|bytes| serde_json::from_slice::<Entry>(&bytes).map_err(io::Error::other));
        match meta {
            Ok(meta)
                if meta.id == id
                    && valid_label(&meta.title, 200)
                    && valid_label(&meta.author, 100) =>
            {
                top.push(meta);
            }
            _ => unreadable += 1,
        }
    }
    Ok(top.finish(unreadable))
}

/// Load one validated publication's HTML off the UI thread.
pub fn read(directory: Option<&Path>, id: &str) -> io::Result<String> {
    if !valid_id(id) {
        return Err(invalid("Invalid artifact ID."));
    }
    let folder = root(directory)?.join(id);
    if !fs::symlink_metadata(&folder)?.is_dir() {
        return Err(invalid("Invalid artifact directory."));
    }
    let bytes = read_bounded(&folder.join("index.html"), HTML_LIMIT)?;
    String::from_utf8(bytes).map_err(|_| invalid("HTML must be UTF-8."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishing_copies_html_and_catalogs_metadata_without_starting_the_app() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source.html");
        fs::write(
            &source,
            "<!doctype html><button>Click</button><script>let count=0;</script>",
        )
        .unwrap();
        let directory = temp.path().join("library");
        assert!(catalog(Some(&directory)).unwrap().entries.is_empty());
        let entry = publish(Some(&directory), &source, "A report", "worker").unwrap();
        fs::remove_file(source).unwrap();
        for created in [directory.clone(), directory.join("artifacts")] {
            let mode = std::os::unix::fs::PermissionsExt::mode(
                &fs::metadata(created).unwrap().permissions(),
            );
            assert_eq!(mode & 0o777, 0o700);
        }
        assert_eq!(
            catalog(Some(&directory)).unwrap().entries,
            vec![entry.clone()]
        );
        assert!(
            read(Some(&directory), &entry.id)
                .unwrap()
                .contains("<script>")
        );
        assert!(read(Some(&directory), "../outside").is_err());
        let link = temp.path().join("link.html");
        std::os::unix::fs::symlink(
            directory
                .join("artifacts")
                .join(&entry.id)
                .join("index.html"),
            &link,
        )
        .unwrap();
        assert!(publish(Some(&directory), &link, "Link", "worker").is_err());
    }

    #[test]
    fn bounded_top_catalog_matches_full_sort_with_ties_boundaries_and_unreadable() {
        let baseline = |items: Vec<Entry>, unreadable: usize| -> Catalog {
            let mut entries = items;
            entries.sort_by(|a, b| b.created_ms.cmp(&a.created_ms).then(b.id.cmp(&a.id)));
            let more = entries.len() > CATALOG_LIMIT;
            entries.truncate(CATALOG_LIMIT);
            Catalog {
                entries,
                more,
                unreadable,
            }
        };
        for count in [0usize, 199, 200, 201, 500] {
            let items: Vec<Entry> = (0..count)
                .map(|i| Entry {
                    // Create ties on created_ms across the 200th boundary.
                    id: format!("00000000-0000-4000-8000-{i:012}"),
                    title: format!("Doc {i}"),
                    author: "worker".into(),
                    created_ms: 1_000_000 + ((i * 37) % 15) as u64,
                })
                .collect();
            let mut top = TopCatalog::new();
            for item in items.clone() {
                top.push(item);
            }
            let got = top.finish(7);
            let want = baseline(items, 7);
            assert!(got == want, "mismatch at count={count}");
            assert_eq!(got.more, count > CATALOG_LIMIT);
        }

        // On-disk check: 205 valid + 3 unreadable directories -> exact entries, more=true, unreadable=3.
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("library");
        let root = directory.join("artifacts");
        fs::create_dir_all(&root).unwrap();
        let mut expected = Vec::new();
        for i in 0..205usize {
            let id = format!("00000000-0000-4000-8000-{i:012}");
            let dir = root.join(&id);
            fs::create_dir(&dir).unwrap();
            let entry = Entry {
                id,
                title: format!("Title {i}"),
                author: "agent".into(),
                created_ms: 10_000 + (i % 10) as u64,
            };
            fs::write(
                dir.join("metadata.json"),
                serde_json::to_vec(&entry).unwrap(),
            )
            .unwrap();
            expected.push(entry);
        }
        for i in 0..3usize {
            let id = format!("11111111-1111-4111-8111-{i:012}");
            let dir = root.join(&id);
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("metadata.json"), b"{corrupt").unwrap();
        }
        let got = catalog(Some(&directory)).unwrap();
        let want = baseline(expected, 3);
        assert!(got == want);
        assert!(got.more);
        assert_eq!(got.unreadable, 3);
    }

    #[test]
    fn top_entry_equality_is_consistent_with_ordering() {
        let a = TopEntry(Entry {
            id: "00000000-0000-4000-8000-000000000001".into(),
            title: "First".into(),
            author: "alpha".into(),
            created_ms: 42,
        });
        let b = TopEntry(Entry {
            id: "00000000-0000-4000-8000-000000000001".into(),
            title: "Different title".into(),
            author: "beta".into(),
            created_ms: 42,
        });
        assert_eq!(a.cmp(&b), std::cmp::Ordering::Equal);
        assert_eq!(a, b);
    }
}
