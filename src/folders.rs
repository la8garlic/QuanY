use crate::{error::Result, format, text::Text};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::Read,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, UNIX_EPOCH},
};
use tokio::sync::watch;

const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;
const MAX_HITS: usize = 200;
/// How deep a scan may descend below the workspace root. A pathologically nested tree must not
/// be able to turn one folder scan into an unbounded walk.
const MAX_WALK_DEPTH: usize = 24;
/// Directories that belong to tooling rather than to the manuscript: they hold tens of thousands
/// of files, are never opened here, and would drown a scan or a search.
const IGNORED_DIRECTORIES: [&str; 3] = [".git", "node_modules", "target"];

#[derive(Default)]
pub struct WorkspaceWatch(Mutex<HashMap<String, Subscription>>);

struct Subscription {
    ref_count: usize,
    changes: watch::Sender<u64>,
    native: Option<RecommendedWatcher>,
    reconnect: Arc<AtomicBool>,
}

impl Subscription {
    fn connect(&mut self, root: &Path) -> notify::Result<()> {
        let changes = self.changes.clone();
        let reconnect = self.reconnect.clone();
        let mut watcher =
            notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
                if result.is_err() {
                    reconnect.store(true, Ordering::Release);
                }
                changes.send_modify(|revision| *revision += 1);
            })?;
        watcher.watch(root, RecursiveMode::Recursive)?;
        self.native = Some(watcher);
        self.changes.send_modify(|revision| *revision += 1);
        Ok(())
    }
}

pub fn root_key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

impl WorkspaceWatch {
    pub fn acquire(&self, root: &Path) {
        let mut subscriptions = self.0.lock().expect("folder watches lock poisoned");
        let subscription = subscriptions
            .entry(root_key(root))
            .or_insert_with(|| Subscription {
                ref_count: 0,
                changes: watch::channel(0).0,
                native: None,
                reconnect: Arc::default(),
            });
        if subscription.ref_count == 0 {
            if let Err(error) = subscription.connect(root) {
                eprintln!(
                    "Folder notifications unavailable for {}: {error}",
                    root.display()
                );
            }
        }
        subscription.ref_count += 1;
    }

    pub fn release(&self, root: &Path) {
        let mut subscriptions = self.0.lock().expect("folder watches lock poisoned");
        let key = root_key(root);
        let subscription = subscriptions
            .get_mut(&key)
            .expect("active folder subscription");
        subscription.ref_count -= 1;
        if subscription.ref_count == 0 {
            subscriptions.remove(&key);
        }
    }

    pub async fn wait_folder_change(&self, root: &Path, after: Option<u64>) -> Option<u64> {
        let (mut changes, interval, reconnect, native) = {
            let mut subscriptions = self.0.lock().expect("folder watches lock poisoned");
            let subscription = subscriptions.get_mut(&root_key(root))?;
            if subscription.reconnect.swap(false, Ordering::AcqRel) {
                subscription.native.take();
            }
            if subscription.native.is_none() {
                if let Err(error) = subscription.connect(root) {
                    eprintln!(
                        "Folder notifications unavailable for {}: {error}",
                        root.display()
                    );
                }
            }
            let native = subscription.native.is_some();
            let interval = Duration::from_secs(if native { 60 } else { 3 });
            (
                subscription.changes.subscribe(),
                interval,
                subscription.reconnect.clone(),
                native,
            )
        };
        let revision = *changes.borrow_and_update();
        if after == Some(revision) {
            match tokio::time::timeout(interval, changes.changed()).await {
                Ok(Ok(())) => tokio::time::sleep(Duration::from_millis(160)).await,
                Ok(Err(_)) => return None,
                // An idle long poll is a heartbeat, not a failure: tearing down a healthy native
                // watcher here would bump the revision and force a full rescan every minute.
                // Only the 3 s degraded poll needs another attempt at connecting.
                Err(_) => {
                    if !native {
                        reconnect.store(true, Ordering::Release);
                    }
                }
            }
        }
        let revision = *changes.borrow();
        Some(revision)
    }
}

/// The size and last write time of one scanned file, so the folder panel can show them without
/// asking the filesystem again for every entry.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct FileMeta {
    /// Unix seconds; `0` when the filesystem does not report a usable timestamp.
    pub modified: i64,
    pub size_bytes: u64,
}

#[derive(Deserialize, Serialize)]
pub struct Folder {
    pub root: PathBuf,
    pub directories: Vec<PathBuf>,
    pub files: Vec<PathBuf>,
    pub errors: Vec<String>,
    /// Keyed by the same relative path that appears in `files`.
    pub file_meta: BTreeMap<PathBuf, FileMeta>,
}

struct Walk<'a> {
    root: &'a Path,
    directories: Vec<PathBuf>,
    entries: Option<fs::ReadDir>,
}

enum Entry {
    Directory(PathBuf),
    File(PathBuf, FileMeta),
    Error(String),
}

impl<'a> Walk<'a> {
    fn new(root: &'a Path) -> Self {
        Self {
            root,
            directories: vec![root.to_owned()],
            entries: None,
        }
    }
}

impl Iterator for Walk<'_> {
    type Item = Entry;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(entry) = self.entries.as_mut().and_then(Iterator::next) {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(error) => {
                        return Some(Entry::Error(format!("{}: {error}", self.root.display())))
                    }
                };
                let path = entry.path();
                let metadata = match entry.metadata() {
                    Ok(metadata) => metadata,
                    Err(error) => {
                        return Some(Entry::Error(format!("{}: {error}", path.display())))
                    }
                };
                // Skip all reparse points, including NTFS directory junctions.
                if metadata.file_attributes() & 0x400 != 0 {
                    continue;
                }
                let relative = path.strip_prefix(self.root).expect("workspace descendant");
                if metadata.is_dir() {
                    let name = path
                        .file_name()
                        .map(|name| name.to_string_lossy().to_lowercase())
                        .unwrap_or_default();
                    if IGNORED_DIRECTORIES.contains(&name.as_str()) {
                        continue;
                    }
                    if relative.components().count() > MAX_WALK_DEPTH {
                        continue;
                    }
                    let relative = relative.to_owned();
                    self.directories.push(path);
                    return Some(Entry::Directory(relative));
                }
                if metadata.is_file() && format::is_supported_path(&path) {
                    let meta = FileMeta {
                        modified: metadata
                            .modified()
                            .ok()
                            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                            .map_or(0, |elapsed| elapsed.as_secs() as i64),
                        size_bytes: metadata.len(),
                    };
                    return Some(Entry::File(relative.to_owned(), meta));
                }
            } else {
                let directory = self.directories.pop()?;
                match fs::read_dir(&directory) {
                    Ok(children) => self.entries = Some(children),
                    Err(error) => {
                        return Some(Entry::Error(format!("{}: {error}", directory.display())))
                    }
                }
            }
        }
    }
}

pub fn scan_folder(root: &Path) -> Folder {
    let mut folder = Folder {
        root: root.to_owned(),
        directories: Vec::new(),
        files: Vec::new(),
        errors: Vec::new(),
        file_meta: BTreeMap::new(),
    };
    for entry in Walk::new(root) {
        match entry {
            Entry::Directory(path) => folder.directories.push(path),
            Entry::File(path, meta) => {
                folder.file_meta.insert(path.clone(), meta);
                folder.files.push(path);
            }
            Entry::Error(error) => folder.errors.push(error),
        }
    }
    folder.directories.sort_unstable();
    folder.files.sort_unstable();
    folder
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SearchHit {
    pub relative: PathBuf,
    pub line: usize,
    pub snippet: String,
    pub matches: usize,
}

#[derive(Default, Deserialize, Serialize)]
pub struct SearchResult {
    pub hits: Vec<SearchHit>,
    pub truncated: bool,
    pub skipped_large: usize,
    pub errors: Vec<String>,
    pub cancelled: bool,
}

pub fn search_folder_contents(
    root: &Path,
    term: &str,
    generation: u64,
    current_gen: &AtomicU64,
    mut hit_found: impl FnMut(&SearchHit) -> Result<()>,
) -> Result<SearchResult> {
    let mut result = SearchResult::default();
    if term.is_empty() {
        return Ok(result);
    }
    let regex = regex::RegexBuilder::new(&regex::escape(term))
        .case_insensitive(true)
        .build()?;
    let active = || generation == current_gen.load(Ordering::Acquire);
    for entry in Walk::new(root) {
        if !active() {
            break;
        }
        let relative = match entry {
            Entry::File(relative, _) => relative,
            Entry::Directory(_) => continue,
            Entry::Error(error) => {
                result.errors.push(error);
                continue;
            }
        };
        let path = root.join(&relative);
        let read = || -> Result<Option<Text>> {
            let file = fs::File::open(&path)?;
            if file.metadata()?.len() > MAX_FILE_BYTES {
                return Ok(None);
            }
            // Bound the read even when an external writer grows the file after metadata.
            let mut bytes = Vec::new();
            file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 > MAX_FILE_BYTES {
                return Ok(None);
            }
            Ok(Some(Text::read(&bytes)?))
        };
        let text = match read() {
            Ok(Some(text)) => text,
            Ok(None) => {
                result.skipped_large += 1;
                continue;
            }
            Err(error) => {
                result.errors.push(format!("{}: {error}", path.display()));
                continue;
            }
        };
        for (index, line) in text.body.split('\n').enumerate() {
            if !active() {
                break;
            }
            let mut matches = regex.find_iter(line);
            let Some(first) = matches.next() else {
                continue;
            };
            if result.hits.len() == MAX_HITS {
                result.truncated = true;
                return Ok(result);
            }
            let before = line[..first.start()]
                .char_indices()
                .rev()
                .nth(59)
                .map_or(0, |(at, _)| at);
            let after = line[first.end()..]
                .char_indices()
                .nth(100)
                .map_or(line.len(), |(at, _)| first.end() + at);
            let hit = SearchHit {
                relative: relative.clone(),
                line: index + 1,
                snippet: line[before..after].chars().take(240).collect(),
                matches: 1 + matches.count(),
            };
            hit_found(&hit)?;
            result.hits.push(hit);
        }
    }
    result.cancelled = !active();
    Ok(result)
}

/// Resolve a workspace-relative path and prove the canonical result still lives inside `root`.
/// This is the single boundary check every file-system command goes through: `..` segments,
/// absolute paths, drive letters and junctions are all refused before anything is touched.
pub(crate) fn path_in_folder(root: &Path, relative: &Path) -> Result<PathBuf> {
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return Err("Expected a relative path inside the workspace folder".into());
    }
    let path = dunce::canonicalize(root.join(relative))?;
    if !path.starts_with(dunce::canonicalize(root)?) {
        return Err("Path is outside the workspace folder".into());
    }
    Ok(path)
}

/// Whether `path` is strictly below `dir`. Windows paths are case-insensitive, so is this.
pub(crate) fn is_within(path: &Path, dir: &Path) -> bool {
    let prefix = format!(
        "{}\\",
        dir.to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_lowercase()
    );
    path.to_string_lossy().to_lowercase().starts_with(&prefix)
}

pub fn document_in_folder(root: &Path, relative: &Path) -> Result<PathBuf> {
    let path = path_in_folder(root, relative)?;
    format::ensure_supported_extension(&path)?;
    Ok(path)
}

pub fn directory_in_folder(root: &Path, relative: &Path) -> Result<PathBuf> {
    let path = path_in_folder(root, relative)?;
    if !path.is_dir() {
        return Err("Expected a workspace directory".into());
    }
    Ok(path)
}

/// One digit run or one lowercased character, so numbers compare numerically.
#[derive(Eq, Ord, PartialEq, PartialOrd)]
enum Chunk {
    Number(u128),
    Text(String),
}

/// Splits a file name into digit runs and single characters so that numbers
/// compare numerically, matching the frontend collator's `numeric: true`.
fn natural_chunks(name: &str) -> Vec<Chunk> {
    fn flush(chunks: &mut Vec<Chunk>, digits: &mut String) {
        if !digits.is_empty() {
            chunks.push(Chunk::Number(
                digits.trim_start_matches('0').parse::<u128>().unwrap_or(0),
            ));
            digits.clear();
        }
    }
    let mut chunks = Vec::new();
    let mut digits = String::new();
    for ch in name.chars() {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else {
            flush(&mut chunks, &mut digits);
            chunks.push(Chunk::Text(ch.to_lowercase().to_string()));
        }
    }
    flush(&mut chunks, &mut digits);
    chunks
}

/// Compares file names the way the frontend collator does: digits compare as
/// numbers so `第2章` sorts before `第10章`, and case is ignored.
///
/// The sort below keys on [`natural_chunks`] directly — its derived `Ord` is exactly this
/// ordering — so this reference implementation only exists for the tests that pin it down.
#[cfg(test)]
fn natural_cmp(left: &str, right: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (left, right) = (natural_chunks(left), natural_chunks(right));
    for (one, two) in left.iter().zip(right.iter()) {
        // A digit run sorts before a character at the same position.
        let order = match (one, two) {
            (Chunk::Number(a), Chunk::Number(b)) => a.cmp(b),
            (Chunk::Number(_), Chunk::Text(_)) => Ordering::Less,
            (Chunk::Text(_), Chunk::Number(_)) => Ordering::Greater,
            (Chunk::Text(a), Chunk::Text(b)) => a.cmp(b),
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    left.len().cmp(&right.len())
}

/// Returns the neighbouring supported document in `current`'s folder, ordered by
/// natural file name. `direction < 0` walks backwards, `direction > 0` forwards;
/// running off either end yields `Ok(None)`.
pub fn adjacent_document(current: &Path, direction: i32) -> Result<Option<PathBuf>> {
    if direction == 0 {
        return Ok(None);
    }
    let Some(parent) = current.parent() else {
        return Ok(None);
    };
    let name = current
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase());
    let mut siblings: Vec<PathBuf> = fs::read_dir(parent)?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && format::is_supported_path(path))
        .collect();
    // Splitting a name into chunks is the expensive part, so build every key once instead of
    // re-splitting both sides on each comparison.
    siblings.sort_by_cached_key(|path| {
        path.file_name()
            .map(|name| natural_chunks(&name.to_string_lossy()))
            .unwrap_or_default()
    });
    let Some(index) = siblings.iter().position(|path| {
        path.file_name()
            .map(|candidate| candidate.to_string_lossy().to_lowercase())
            == name
    }) else {
        return Ok(None);
    };
    let target = if direction < 0 {
        index.checked_sub(1)
    } else {
        index.checked_add(1).filter(|next| *next < siblings.len())
    };
    Ok(target.map(|at| siblings[at].clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_one_subscription_per_root_until_last_release() -> Result<()> {
        let first = tempfile::tempdir()?;
        let second = tempfile::tempdir()?;
        let watches = WorkspaceWatch::default();
        watches.acquire(first.path());
        watches.acquire(first.path());
        watches.acquire(second.path());
        {
            let roots = watches.0.lock().expect("subscriptions");
            assert_eq!(roots.len(), 2);
            assert_eq!(roots[&root_key(first.path())].ref_count, 2);
            assert!(roots[&root_key(first.path())].native.is_some());
        }
        watches.release(first.path());
        assert_eq!(watches.0.lock().expect("subscriptions").len(), 2);
        watches.release(first.path());
        assert_eq!(watches.0.lock().expect("subscriptions").len(), 1);
        watches.release(second.path());
        assert!(watches.0.lock().expect("subscriptions").is_empty());
        Ok(())
    }

    #[test]
    fn scans_nested_folders_and_streams_matches_from_multiple_encodings() -> Result<()> {
        let root = tempfile::tempdir()?;
        fs::create_dir(root.path().join("子目录"))?;
        fs::write(
            root.path().join("子目录").join("utf8.TXT"),
            "第一行\n中文中文",
        )?;
        fs::write(root.path().join("gb.txt"), b"\xd6\xd0\xce\xc4\r\n")?;
        fs::write(root.path().join("utf16.txt"), b"\xff\xfe\x2d\x4e\x87\x65")?;
        fs::write(root.path().join("skip.exe"), "中文")?;
        fs::File::create(root.path().join("large.txt"))?.set_len(MAX_FILE_BYTES + 1)?;
        let folder = scan_folder(root.path());
        assert_eq!(folder.directories, [Path::new("子目录")]);
        assert_eq!(folder.files.len(), 4);
        assert!(folder.errors.is_empty());
        let generation = AtomicU64::new(1);
        let mut streamed = Vec::new();
        let result = search_folder_contents(root.path(), "中文", 1, &generation, |hit| {
            streamed.push(hit.relative.clone());
            Ok(())
        })?;
        assert_eq!(result.skipped_large, 1);
        assert_eq!(result.hits.len(), 3);
        assert_eq!(streamed.len(), 3);
        let hit = result
            .hits
            .iter()
            .find(|hit| hit.relative.ends_with("utf8.TXT"))
            .expect("UTF-8 hit");
        assert_eq!((hit.line, hit.matches), (2, 2));
        for file in ["gb.txt", "utf16.txt"] {
            let hit = result
                .hits
                .iter()
                .find(|hit| hit.relative.ends_with(file))
                .expect("matching encoded text");
            assert_eq!((hit.line, hit.matches), (1, 1));
        }
        assert!(!result.truncated);
        let result = search_folder_contents(root.path(), "中文", 1, &generation, |_| {
            generation.fetch_add(1, Ordering::AcqRel);
            Ok(())
        })?;
        assert!(result.cancelled);
        assert_eq!(result.hits.len(), 1);
        let result =
            search_folder_contents(root.path(), "中文", 1, &generation, |_| unreachable!())?;
        assert!(result.cancelled);
        assert!(result.hits.is_empty());
        Ok(())
    }

    #[test]
    fn scan_reports_file_metadata_and_refuses_to_escape_the_root() -> Result<()> {
        let root = tempfile::tempdir()?;
        fs::write(root.path().join("章一.txt"), "正文")?;
        let folder = scan_folder(root.path());
        let meta = folder
            .file_meta
            .get(Path::new("章一.txt"))
            .expect("metadata for every scanned file");
        assert_eq!(meta.size_bytes, "正文".len() as u64);
        assert!(meta.modified > 0, "a real file has a write time");
        assert_eq!(folder.files, [Path::new("章一.txt")]);
        for relative in [
            "",
            "..\\outside.txt",
            "../outside.txt",
            "C:\\Windows\\win.txt",
            "\\\\server\\share\\a.txt",
        ] {
            assert!(
                path_in_folder(root.path(), Path::new(relative)).is_err(),
                "{relative:?} must be refused"
            );
        }
        assert_eq!(
            path_in_folder(root.path(), Path::new("章一.txt"))?,
            dunce::canonicalize(root.path().join("章一.txt"))?
        );
        Ok(())
    }

    /// Version-control and dependency directories belong to tooling, never to the manuscript, so
    /// a scan must not descend into them — whatever case they were created with.
    #[test]
    fn skips_vcs_and_dependency_directories() -> Result<()> {
        let root = tempfile::tempdir()?;
        fs::write(root.path().join("正文.txt"), "正文")?;
        for ignored in [".git", "node_modules", "TARGET"] {
            let directory = root.path().join(ignored);
            fs::create_dir(&directory)?;
            fs::write(directory.join("hidden.txt"), "hidden")?;
        }
        let folder = scan_folder(root.path());
        assert!(
            folder.directories.is_empty(),
            "ignored directories leaked: {:?}",
            folder.directories
        );
        assert_eq!(folder.files, [Path::new("正文.txt")]);
        let generation = AtomicU64::new(1);
        let result = search_folder_contents(root.path(), "hidden", 1, &generation, |_| Ok(()))?;
        assert!(result.hits.is_empty());
        Ok(())
    }

    #[test]
    fn truncates_on_hit_after_limit() -> Result<()> {
        let root = tempfile::tempdir()?;
        let generation = AtomicU64::new(1);
        let path = root.path().join("matches.txt");
        for (count, truncated) in [(MAX_HITS, false), (MAX_HITS + 1, true)] {
            fs::write(&path, "Match\n".repeat(count))?;
            let result = search_folder_contents(root.path(), "match", 1, &generation, |_| Ok(()))?;
            assert_eq!(result.truncated, truncated);
            assert_eq!(result.hits.len(), MAX_HITS);
        }
        Ok(())
    }

    #[test]
    fn walks_siblings_in_natural_order() -> Result<()> {
        let root = tempfile::tempdir()?;
        for name in [
            "第1章.txt",
            "第2章.txt",
            "第10章.txt",
            "第3章.TXT",
            "第4章.md",
            "笔记.pdf",
            "子目录",
        ] {
            let path = root.path().join(name);
            if name == "子目录" {
                fs::create_dir(&path)?;
            } else {
                fs::write(&path, "正文")?;
            }
        }
        let name_of = |found: Option<PathBuf>| {
            found.map(|path| {
                path.file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_default()
            })
        };
        let next = |name: &str| adjacent_document(&root.path().join(name), 1);
        let previous = |name: &str| adjacent_document(&root.path().join(name), -1);

        // 第2章 precedes 第10章, and unsupported files and folders stay out of the sequence.
        assert_eq!(name_of(next("第1章.txt")?).as_deref(), Some("第2章.txt"));
        assert_eq!(name_of(next("第2章.txt")?).as_deref(), Some("第3章.TXT"));
        assert_eq!(name_of(next("第3章.TXT")?).as_deref(), Some("第4章.md"));
        assert_eq!(name_of(next("第4章.md")?).as_deref(), Some("第10章.txt"));
        assert_eq!(
            name_of(previous("第10章.txt")?).as_deref(),
            Some("第4章.md")
        );
        assert_eq!(name_of(previous("第4章.md")?).as_deref(), Some("第3章.TXT"));
        assert_eq!(
            name_of(previous("第3章.TXT")?).as_deref(),
            Some("第2章.txt")
        );
        assert_eq!(
            name_of(previous("第2章.txt")?).as_deref(),
            Some("第1章.txt")
        );

        // Both ends report no neighbour instead of wrapping around.
        assert_eq!(previous("第1章.txt")?, None);
        assert_eq!(next("第10章.txt")?, None);
        assert_eq!(adjacent_document(&root.path().join("第1章.txt"), 0)?, None);
        // A file outside the supported sequence has no position in it.
        assert_eq!(next("笔记.pdf")?, None);
        Ok(())
    }

    #[test]
    fn natural_cmp_orders_numbers_numerically() {
        use std::cmp::Ordering;
        assert_eq!(natural_cmp("第2章.txt", "第10章.txt"), Ordering::Less);
        assert_eq!(natural_cmp("第10章.txt", "第2章.txt"), Ordering::Greater);
        assert_eq!(natural_cmp("第02章.txt", "第2章.txt"), Ordering::Equal);
        assert_eq!(natural_cmp("a.txt", "B.txt"), Ordering::Less);
        assert_eq!(natural_cmp("第1章.txt", "第1章.txt"), Ordering::Equal);
    }
}
