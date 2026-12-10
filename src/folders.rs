use crate::{
    error::{Error, Result},
    format,
    text::Text,
};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap},
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, UNIX_EPOCH},
};
use tokio::sync::watch;
use windows_namespace_request_sys::query::{FileInformationClass, QueryFileInformation};

pub(crate) const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;
const MAX_HITS: usize = 200;
const SEARCH_BATCH_SIZE: usize = 4;
/// Upper bound on a compiled pattern's program size, so a pathological (or adversarial) regex
/// cannot turn one search — or one replacement pass — into an out-of-memory abort.
const REGEX_SIZE_LIMIT: usize = 2 * 1024 * 1024;
/// How deep a scan may descend below the workspace root. A pathologically nested tree must not
/// be able to turn one folder scan into an unbounded walk.
const MAX_WALK_DEPTH: usize = 24;
/// Directories that belong to tooling rather than to the manuscript: they hold tens of thousands
/// of files, are never opened here, and would drown a scan or a search.
pub(crate) const IGNORED_DIRECTORIES: [&str; 3] = [".git", "node_modules", "target"];

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
/// `FileAttributeTagInfo` in Win32 `FILE_INFO_BY_HANDLE_CLASS`.
const FILE_ATTRIBUTE_TAG_INFO_CLASS: i32 = 9;

pub(crate) fn is_ignored_directory_name(name: &OsStr) -> bool {
    let lower = name.to_string_lossy().to_lowercase();
    IGNORED_DIRECTORIES.contains(&lower.as_str())
}

/// Only NTFS symlinks and mount-point junctions redirect filesystem traversal outside the
/// workspace; cloud placeholders (OneDrive/iCloud/Dropbox `0x9000_xxxx`), deduplication, and
/// WOF compression reparse tags are regular entries.
pub(crate) fn is_disallowed_reparse_tag(tag: u32) -> bool {
    matches!(tag, IO_REPARSE_TAG_MOUNT_POINT | IO_REPARSE_TAG_SYMLINK)
}

fn query_reparse_tag(path: &Path) -> io::Result<u32> {
    let file = File::options()
        .access_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let info = QueryFileInformation::new(
        file,
        FileInformationClass::from_raw(FILE_ATTRIBUTE_TAG_INFO_CLASS),
    )
    .with_capacity(8)
    .perform()
    .map_err(io::Error::other)?;
    let bytes: [u8; 4] = info
        .get(4..8)
        .and_then(|slice| slice.try_into().ok())
        .ok_or_else(|| io::Error::other("Truncated FILE_ATTRIBUTE_TAG_INFO response"))?;
    Ok(u32::from_le_bytes(bytes))
}

/// Returns `true` when `path` is a symlink or directory junction (never following the link),
/// while allowing non-redirecting reparse points such as OneDrive Files On-Demand.
pub(crate) fn is_disallowed_reparse_point_with_meta(
    path: &Path,
    metadata: &fs::Metadata,
) -> io::Result<bool> {
    if metadata.file_type().is_symlink() {
        return Ok(true);
    }
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
        return Ok(false);
    }
    Ok(is_disallowed_reparse_tag(query_reparse_tag(path)?))
}

#[derive(Default)]
pub struct WorkspaceWatch(Arc<Mutex<HashMap<String, Subscription>>>);

struct Subscription {
    root: PathBuf,
    ref_count: usize,
    suspended: usize,
    changes: watch::Sender<u64>,
    native: Option<RecommendedWatcher>,
    reconnect: Arc<AtomicBool>,
}

fn is_staging_temp_component(name: &OsStr) -> bool {
    let path = Path::new(name);
    if path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("tmp"))
    {
        return true;
    }
    path.extension().is_none() && name.to_string_lossy().to_lowercase().starts_with(".tmp")
}

fn is_ignored_workspace_path(root: &Path, path: &Path) -> bool {
    let relative = strip_prefix_ci(path, root).unwrap_or_else(|| path.to_path_buf());
    relative.components().any(|component| match component {
        Component::Normal(name) => {
            is_ignored_directory_name(name) || is_staging_temp_component(name)
        }
        _ => false,
    })
}

fn should_notify_workspace_event(root: &Path, event: &notify::Event) -> bool {
    if event.need_rescan() {
        return true;
    }
    if event.kind.is_access() {
        return false;
    }
    if event.paths.is_empty() {
        return true;
    }
    event
        .paths
        .iter()
        .any(|path| !is_ignored_workspace_path(root, path))
}

impl Subscription {
    fn connect(&mut self, root: &Path) -> notify::Result<()> {
        let changes = self.changes.clone();
        let reconnect = self.reconnect.clone();
        let watched_root = root.to_path_buf();
        let mut watcher =
            notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
                match result {
                    Ok(event) => {
                        if !should_notify_workspace_event(&watched_root, &event) {
                            return;
                        }
                    }
                    Err(_) => {
                        reconnect.store(true, Ordering::Release);
                    }
                }
                changes.send_modify(|revision| *revision += 1);
            })?;
        watcher.watch(root, RecursiveMode::Recursive)?;
        self.native = Some(watcher);
        self.changes.send_modify(|revision| *revision += 1);
        Ok(())
    }

    fn disconnect(&mut self) {
        if let Some(mut watcher) = self.native.take() {
            let _ = watcher.unwatch(&self.root);
            // `configure` waits for the Windows notify thread to finish the queued unwatch
            // and close its `ReadDirectoryChangesW` handle before a rename/delete begins.
            let _ = watcher.configure(notify::Config::default());
        }
    }
}

pub fn root_key(path: &Path) -> String {
    strip_verbatim_prefix(path).to_string_lossy().to_lowercase()
}

impl WorkspaceWatch {
    pub fn acquire(&self, root: &Path) {
        let mut subscriptions = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let subscription = subscriptions
            .entry(root_key(root))
            .or_insert_with(|| Subscription {
                root: root.to_path_buf(),
                ref_count: 0,
                suspended: 0,
                changes: watch::channel(0).0,
                native: None,
                reconnect: Arc::default(),
            });
        if subscription.ref_count == 0 && subscription.suspended == 0 {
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
        let mut subscriptions = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = root_key(root);
        let subscription = subscriptions
            .get_mut(&key)
            .expect("active folder subscription");
        subscription.ref_count -= 1;
        if subscription.ref_count == 0 {
            subscription.disconnect();
            subscriptions.remove(&key);
        }
    }

    /// Temporarily release any recursive directory watch covering or inside `target` so Win32
    /// directory renames/moves/deletes cannot be blocked by an open `ReadDirectoryChangesW` handle.
    pub fn suspend_under(&self, target: &Path) -> Vec<PathBuf> {
        let mut subscriptions = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut suspended = Vec::new();
        for subscription in subscriptions.values_mut() {
            if same_path_ci(&subscription.root, target)
                || is_within(target, &subscription.root)
                || is_within(&subscription.root, target)
            {
                subscription.suspended += 1;
                subscription.disconnect();
                suspended.push(subscription.root.clone());
            }
        }
        suspended
    }

    pub fn resume(&self, roots: &[PathBuf]) {
        let mut subscriptions = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for root in roots {
            if let Some(subscription) = subscriptions.get_mut(&root_key(root)) {
                subscription.suspended = subscription.suspended.saturating_sub(1);
                if subscription.suspended == 0
                    && subscription.ref_count > 0
                    && subscription.native.is_none()
                {
                    let watched = subscription.root.clone();
                    if let Err(error) = subscription.connect(&watched) {
                        eprintln!(
                            "Folder notifications unavailable for {}: {error}",
                            watched.display()
                        );
                    }
                }
            }
        }
    }

    pub async fn wait_folder_change(&self, root: &Path, after: Option<u64>) -> Option<u64> {
        let subscriptions = Arc::clone(&self.0);
        let key = root_key(root);
        let watched_root = root.to_path_buf();
        let setup = tokio::task::spawn_blocking(move || {
            let mut subscriptions = subscriptions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let subscription = subscriptions.get_mut(&key)?;
            if subscription.suspended == 0 {
                if subscription.reconnect.swap(false, Ordering::AcqRel) {
                    subscription.native.take();
                }
                if subscription.native.is_none() {
                    if let Err(error) = subscription.connect(&watched_root) {
                        eprintln!(
                            "Folder notifications unavailable for {}: {error}",
                            watched_root.display()
                        );
                    }
                }
            }
            let native = subscription.native.is_some();
            let interval = Duration::from_secs(if native { 60 } else { 3 });
            Some((
                subscription.changes.subscribe(),
                interval,
                subscription.reconnect.clone(),
                native,
            ))
        })
        .await;
        let (mut changes, interval, reconnect, native) = match setup {
            Ok(Some(setup)) => setup,
            Ok(None) => return None,
            Err(error) => panic!("folder watcher setup task panicked: {error}"),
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
                        return Some(Entry::Error(format!("{}: {error}", self.root.display())));
                    }
                };
                let path = entry.path();
                let kind = match entry.file_type() {
                    Ok(kind) => kind,
                    Err(error) => {
                        return Some(Entry::Error(format!("{}: {error}", path.display())));
                    }
                };
                if kind.is_symlink() {
                    continue;
                }
                if kind.is_dir() && path.file_name().is_some_and(is_ignored_directory_name) {
                    continue;
                }
                if kind.is_file() && !format::is_supported_path(&path) {
                    continue;
                }
                let metadata = match fs::symlink_metadata(&path) {
                    Ok(metadata) => metadata,
                    Err(error) => {
                        return Some(Entry::Error(format!("{}: {error}", path.display())));
                    }
                };
                match is_disallowed_reparse_point_with_meta(&path, &metadata) {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(error) => {
                        return Some(Entry::Error(format!("{}: {error}", path.display())));
                    }
                }
                let relative = path.strip_prefix(self.root).expect("workspace descendant");
                if metadata.is_dir() {
                    if relative.components().count() > MAX_WALK_DEPTH {
                        continue;
                    }
                    let relative = relative.to_owned();
                    self.directories.push(path);
                    return Some(Entry::Directory(relative));
                }
                if metadata.is_file() {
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
                        return Some(Entry::Error(format!("{}: {error}", directory.display())));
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

/// How one folder search is matched. Every field has a default, so an older front end that sends
/// no options at all keeps the plain case-insensitive literal scan it always had.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct SearchOptions {
    #[serde(default)]
    pub case_sensitive: bool,
    #[serde(default)]
    pub regex: bool,
    #[serde(default)]
    pub whole_word: bool,
    /// Only match these extensions (lowercase, no dot, e.g. `["md"]`); `None` or an empty list
    /// means every supported format.
    #[serde(default)]
    pub extensions: Option<Vec<String>>,
}

fn is_ascii_word(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

/// Compile a term into a matcher, or reject it as a validation error.
///
/// A literal term is escaped; a regex term is used verbatim. For literal searches, `whole_word`
/// adds an ASCII word boundary only on edges that start or end with a word character (so CJK
/// runs keep matching). For regex searches, `whole_word` always wraps as `\b(?:...)\b` because the
/// edges may be metacharacters such as `(foo|bar)` or `foo\s`.
pub(crate) fn compile_pattern(term: &str, options: &SearchOptions) -> Result<regex::Regex> {
    let escaped;
    let body = if options.regex {
        term
    } else {
        escaped = regex::escape(term);
        &escaped
    };
    let mut pattern = String::with_capacity(body.len() + 10);
    let boundary_start =
        options.whole_word && (options.regex || term.chars().next().is_some_and(is_ascii_word));
    let boundary_end =
        options.whole_word && (options.regex || term.chars().last().is_some_and(is_ascii_word));
    if boundary_start {
        pattern.push_str(r"\b");
    }
    pattern.push_str("(?:");
    pattern.push_str(body);
    pattern.push(')');
    if boundary_end {
        pattern.push_str(r"\b");
    }
    regex::RegexBuilder::new(&pattern)
        .case_insensitive(!options.case_sensitive)
        .size_limit(REGEX_SIZE_LIMIT)
        .build()
        .map_err(|error| {
            Error::validation(format!("Invalid search pattern / 搜索表达式无效: {error}"))
        })
}

/// Replace every match line-by-line so `^`, `$`, and `\s+` match the exact same lines as
/// [`search_folder_with_options`]. Literal mode inserts the replacement verbatim (no `$1`
/// expansion); a regex search may reference capture groups.
pub fn replace_matches<'t>(
    regex: &regex::Regex,
    body: &'t str,
    replacement: &'t str,
    literal: bool,
) -> (Cow<'t, str>, usize) {
    let mut total = 0usize;
    let mut out: Option<String> = None;
    let mut offset = 0usize;
    for line in body.split('\n') {
        let mut matches = regex.captures_iter(line).peekable();
        if matches.peek().is_some() {
            let first_replaced_line = out.is_none();
            let buf = out.get_or_insert_with(|| {
                let mut buf = String::with_capacity(body.len());
                buf.push_str(&body[..offset]);
                buf
            });
            if offset > 0 && !first_replaced_line {
                buf.push('\n');
            }
            let mut copied = 0;
            for captures in matches {
                let whole = captures.get_match();
                buf.push_str(&line[copied..whole.start()]);
                if literal {
                    buf.push_str(replacement);
                } else {
                    captures.expand(replacement, buf);
                }
                copied = whole.end();
                total += 1;
            }
            buf.push_str(&line[copied..]);
        } else if let Some(buf) = out.as_mut() {
            if offset > 0 {
                buf.push('\n');
            }
            buf.push_str(line);
        }
        offset += line.len() + 1;
    }
    match out {
        Some(replaced) => (Cow::Owned(replaced), total),
        None => (Cow::Borrowed(body), 0),
    }
}

/// The key an unsaved buffer is filed under: a normalised relative path, `/` separated and
/// lowercased, matching the frontend's notion of the same file.
pub(crate) fn override_key(relative: &Path) -> String {
    relative.to_string_lossy().replace('\\', "/").to_lowercase()
}

fn extension_allowed(relative: &Path, options: &SearchOptions) -> bool {
    let Some(extensions) = options.extensions.as_ref() else {
        return true;
    };
    if extensions.is_empty() {
        return true;
    }
    let Some(extension) = relative.extension().and_then(|value| value.to_str()) else {
        return false;
    };
    let extension = extension.to_ascii_lowercase();
    extensions.iter().any(|allowed| {
        allowed
            .trim_start_matches('.')
            .eq_ignore_ascii_case(&extension)
    })
}

struct FileSearchResult {
    hits: Vec<SearchHit>,
    truncated: bool,
    skipped_large: usize,
    errors: Vec<String>,
}

fn search_one_file(
    root: &Path,
    relative: &Path,
    metadata: &FileMeta,
    regex: &regex::Regex,
    overrides: &HashMap<String, String>,
    active: &impl Fn() -> bool,
) -> FileSearchResult {
    let mut result = FileSearchResult {
        hits: Vec::new(),
        truncated: false,
        skipped_large: 0,
        errors: Vec::new(),
    };
    if !active() {
        return result;
    }
    let path = root.join(relative);
    let mut raw = Vec::new();
    let body: Cow<'_, str> = match overrides.get(&override_key(relative)) {
        Some(pending) => Cow::Borrowed(pending.as_str()),
        None => {
            raw.reserve(metadata.size_bytes.min(MAX_FILE_BYTES) as usize);
            let mut read = || -> Result<bool> {
                let file = fs::File::open(&path)?;
                if file.metadata()?.len() > MAX_FILE_BYTES {
                    return Ok(false);
                }
                file.take(MAX_FILE_BYTES + 1).read_to_end(&mut raw)?;
                Ok(raw.len() as u64 <= MAX_FILE_BYTES)
            };
            match read() {
                Ok(true) => match Text::decode_for_search(&raw) {
                    Ok(text) => text,
                    Err(error) => {
                        result.errors.push(format!("{}: {error}", path.display()));
                        return result;
                    }
                },
                Ok(false) => {
                    result.skipped_large = 1;
                    return result;
                }
                Err(error) => {
                    result.errors.push(format!("{}: {error}", path.display()));
                    return result;
                }
            }
        }
    };
    for (index, line) in body.split('\n').enumerate() {
        if !active() {
            break;
        }
        let mut matches = regex.find_iter(line);
        let Some(first) = matches.next() else {
            continue;
        };
        if result.hits.len() == MAX_HITS {
            result.truncated = true;
            break;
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
        result.hits.push(SearchHit {
            relative: relative.to_owned(),
            line: index + 1,
            snippet: line[before..after].chars().take(240).collect(),
            matches: 1 + matches.count(),
        });
    }
    result
}

/// Search the folder with the requested matching rules.
///
/// `overrides` maps a normalised relative path to the newest body SQLite holds for a document
/// whose edits are not on disk yet (`pending = 1`). A file listed there is searched in memory, so
/// a search never reports a stale line from the copy on disk.
pub fn search_folder_with_options(
    root: &Path,
    term: &str,
    options: &SearchOptions,
    overrides: &HashMap<String, String>,
    generation: u64,
    current_gen: &AtomicU64,
    mut hit_found: impl FnMut(&SearchHit) -> Result<()>,
) -> Result<SearchResult> {
    let mut result = SearchResult::default();
    if term.is_empty() {
        return Ok(result);
    }
    let regex = compile_pattern(term, options)?;
    let active = || generation == current_gen.load(Ordering::Acquire);
    let mut walk = Walk::new(root);
    let workers = std::thread::available_parallelism()
        .map_or(1, |count| count.get())
        .min(SEARCH_BATCH_SIZE);
    let (job_sender, job_receiver) = std::sync::mpsc::channel();
    let job_receiver = std::sync::Mutex::new(job_receiver);
    let (result_sender, result_receiver) = std::sync::mpsc::channel();
    std::thread::scope(|scope| -> Result<()> {
        for _ in 0..workers {
            let job_receiver = &job_receiver;
            let result_sender = result_sender.clone();
            let active = &active;
            let regex = &regex;
            scope.spawn(move || loop {
                let job = job_receiver
                    .lock()
                    .expect("search job receiver lock")
                    .recv();
                let Ok((index, entry)) = job else { break };
                let outcome =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match entry {
                        Entry::File(relative, metadata) => {
                            search_one_file(root, &relative, &metadata, regex, overrides, active)
                        }
                        Entry::Error(error) => FileSearchResult {
                            hits: Vec::new(),
                            truncated: false,
                            skipped_large: 0,
                            errors: vec![error],
                        },
                        Entry::Directory(_) => unreachable!(),
                    }));
                match outcome {
                    Ok(file_result) => {
                        let _ = result_sender.send(Ok((index, file_result)));
                    }
                    Err(panic) => {
                        let _ = result_sender.send(Err(panic));
                        break;
                    }
                }
            });
        }
        drop(result_sender);

        while active() {
            let mut batch_size = 0;
            while batch_size < SEARCH_BATCH_SIZE && active() {
                let Some(entry) = walk.next() else { break };
                match &entry {
                    Entry::File(relative, _) if !extension_allowed(relative, options) => continue,
                    Entry::Directory(_) => continue,
                    _ => {}
                }
                job_sender
                    .send((batch_size, entry))
                    .expect("search worker queue");
                batch_size += 1;
            }
            if batch_size == 0 {
                break;
            }
            let mut completed = (0..batch_size).map(|_| None).collect::<Vec<_>>();
            for _ in 0..batch_size {
                let (index, file_result) =
                    match result_receiver.recv().expect("search worker result") {
                        Ok(result) => result,
                        Err(panic) => std::panic::resume_unwind(panic),
                    };
                completed[index] = Some(file_result);
            }
            for file_result in completed {
                let file_result = file_result.expect("search result index");
                result.skipped_large += file_result.skipped_large;
                result.errors.extend(file_result.errors);
                for hit in file_result.hits {
                    if !active() {
                        return Ok(());
                    }
                    if result.hits.len() == MAX_HITS {
                        result.truncated = true;
                        return Ok(());
                    }
                    hit_found(&hit)?;
                    result.hits.push(hit);
                }
                if file_result.truncated {
                    result.truncated = true;
                }
                if result.truncated || !active() {
                    return Ok(());
                }
            }
        }
        drop(job_sender);
        Ok(())
    })?;
    result.cancelled = !active();
    Ok(result)
}

/// The plain case-insensitive literal scan, kept for every caller that has no options to offer.
#[cfg(test)]
pub fn search_folder_contents(
    root: &Path,
    term: &str,
    generation: u64,
    current_gen: &AtomicU64,
    hit_found: impl FnMut(&SearchHit) -> Result<()>,
) -> Result<SearchResult> {
    search_folder_with_options(
        root,
        term,
        &SearchOptions::default(),
        &HashMap::new(),
        generation,
        current_gen,
        hit_found,
    )
}

/// Drop the verbatim `\\?\` prefix (`\\?\C:\...` -> `C:\...`, `\\?\UNC\...` -> `\\...`)
/// so long (>=260 char) and short Windows paths that name the same location compare equal.
pub(crate) fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    let Some(rest) = text.strip_prefix(r"\\?\") else {
        return path.to_path_buf();
    };
    if rest.len() > 4 && rest.is_char_boundary(4) && rest[..4].eq_ignore_ascii_case(r"UNC\") {
        return PathBuf::from(format!(r"\\{}", &rest[4..]));
    }
    PathBuf::from(rest)
}

pub(crate) fn same_component(left: &Component<'_>, right: &Component<'_>) -> bool {
    if left.as_os_str() == right.as_os_str() {
        return true;
    }
    let left = left.as_os_str().to_string_lossy();
    let right = right.as_os_str().to_string_lossy();
    left.eq_ignore_ascii_case(&right)
        || (!left.is_ascii() && !right.is_ascii() && left.to_lowercase() == right.to_lowercase())
}

/// Strip `prefix` from `path` comparing one component at a time, case-insensitively and
/// normalizing any `\\?\` / `\\?\UNC\` verbatim prefix.
pub(crate) fn strip_prefix_ci(path: &Path, prefix: &Path) -> Option<PathBuf> {
    let path = strip_verbatim_prefix(path);
    let prefix = strip_verbatim_prefix(prefix);
    let mut rest = path.components();
    for expected in prefix.components() {
        let actual = rest.next()?;
        if !same_component(&actual, &expected) {
            return None;
        }
    }
    let mut suffix = PathBuf::new();
    for component in rest {
        suffix.push(component.as_os_str());
    }
    Some(suffix)
}

/// Whether both paths name the same location, ignoring case and `\\?\` verbatim prefixes.
pub(crate) fn same_path_ci(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    strip_prefix_ci(left, right).is_some_and(|rest| rest.as_os_str().is_empty())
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
    let root = dunce::canonicalize(root)?;
    let path = dunce::canonicalize(root.join(relative))?;
    if !is_within(&path, &root) {
        return Err("Path is outside the workspace folder".into());
    }
    Ok(path)
}

/// Whether `path` is strictly below `dir`. Windows paths are case-insensitive, so is this.
pub(crate) fn is_within(path: &Path, dir: &Path) -> bool {
    if path == dir {
        return false;
    }
    strip_prefix_ci(path, dir).is_some_and(|rest| !rest.as_os_str().is_empty())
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

    #[test]
    fn reparse_tag_classifier_only_rejects_symlinks_and_mount_points() {
        assert!(is_disallowed_reparse_tag(IO_REPARSE_TAG_SYMLINK));
        assert!(is_disallowed_reparse_tag(IO_REPARSE_TAG_MOUNT_POINT));
        // Cloud placeholders (OneDrive/iCloud/Dropbox), dedup, WOF, ProjFS must be allowed.
        for allowed in [
            0x9000_001A, // IO_REPARSE_TAG_CLOUD
            0x9000_101A, // IO_REPARSE_TAG_CLOUD_1
            0x9000_F01A, // IO_REPARSE_TAG_CLOUD_MASK
            0x8000_0017, // IO_REPARSE_TAG_DEDUP
            0x8000_0014, // IO_REPARSE_TAG_WOF
            0x9000_001C, // IO_REPARSE_TAG_PROJFS
            0,
        ] {
            assert!(!is_disallowed_reparse_tag(allowed), "tag {allowed:#x}");
        }
    }

    #[test]
    fn scan_skips_junctions_and_symlinks() -> Result<()> {
        let root = tempfile::tempdir()?;
        let outside = tempfile::tempdir()?;
        fs::write(outside.path().join("escaped.txt"), "secret")?;
        fs::write(root.path().join("local.txt"), "ok")?;

        let junction = root.path().join("junc");
        let status = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&junction)
            .arg(outside.path())
            .status()?;
        if status.success() {
            let meta = fs::symlink_metadata(&junction)?;
            assert!(is_disallowed_reparse_point_with_meta(&junction, &meta)?);
            let folder = scan_folder(root.path());
            assert_eq!(folder.files, [Path::new("local.txt")]);
            assert!(folder.directories.is_empty());
        }
        Ok(())
    }

    #[test]
    fn verbatim_prefix_paths_compare_and_contain_consistently() -> Result<()> {
        let short_dir = Path::new(r"C:\Notes\Volume");
        let long_child = Path::new(r"\\?\C:\notes\volume\sub\chapter.md");
        assert!(is_within(long_child, short_dir));
        assert_eq!(
            strip_prefix_ci(long_child, short_dir),
            Some(PathBuf::from(r"sub\chapter.md"))
        );
        assert!(same_path_ci(
            Path::new(r"\\?\C:\Notes\Volume"),
            Path::new(r"c:\notes\volume")
        ));

        let unc_dir = Path::new(r"\\Server\Share\Notes");
        let unc_long = Path::new(r"\\?\UNC\server\share\notes\chapter.md");
        assert!(is_within(unc_long, unc_dir));
        assert_eq!(
            strip_prefix_ci(unc_long, unc_dir),
            Some(PathBuf::from("chapter.md"))
        );
        assert!(!is_within(
            Path::new(r"\\?\C:\Notes\Volume2\a.md"),
            short_dir
        ));
        assert!(!is_within(short_dir, short_dir));

        let root = tempfile::tempdir()?;
        let deep = root
            .path()
            .join("a".repeat(90))
            .join("b".repeat(90))
            .join("c".repeat(90));
        fs::create_dir_all(&deep)?;
        let deep_file = deep.join("long.txt");
        fs::write(&deep_file, "long path")?;
        let rel = PathBuf::from("a".repeat(90))
            .join("b".repeat(90))
            .join("c".repeat(90))
            .join("long.txt");
        let resolved = path_in_folder(root.path(), &rel)?;
        assert!(is_within(&resolved, &dunce::canonicalize(root.path())?));
        Ok(())
    }

    #[test]
    fn workspace_watch_filters_access_ignored_dirs_and_temp_files() -> Result<()> {
        use notify::{
            event::{AccessKind, CreateKind, Flag, ModifyKind},
            Event, EventKind,
        };
        let root = Path::new(r"C:\Workspace\target-root");
        let access =
            Event::new(EventKind::Access(AccessKind::Read)).add_path(root.join("chapter.txt"));
        assert!(!should_notify_workspace_event(root, &access));

        for ignored in [
            root.join(".git").join("index"),
            root.join("node_modules").join("pkg").join("a.txt"),
            root.join("TARGET").join("debug").join("a.txt"),
            root.join(".tmpAbC123"),
            root.join(".tmpAbC123").join("deleting"),
            root.join("chapter.txt.tmp"),
        ] {
            let ev = Event::new(EventKind::Create(CreateKind::File)).add_path(ignored);
            assert!(!should_notify_workspace_event(root, &ev));
        }

        let real =
            Event::new(EventKind::Modify(ModifyKind::Any)).add_path(root.join("chapter.txt"));
        assert!(should_notify_workspace_event(root, &real));

        let rescan = Event::new(EventKind::Other).set_flag(Flag::Rescan);
        assert!(should_notify_workspace_event(root, &rescan));
        Ok(())
    }

    #[test]
    fn workspace_watch_suspend_releases_directory_handle_for_rename() -> Result<()> {
        let parent = tempfile::tempdir()?;
        let root = parent.path().join("workspace");
        let renamed = parent.path().join("workspace-renamed");
        fs::create_dir(&root)?;
        let watches = WorkspaceWatch::default();
        watches.acquire(&root);
        let suspended = watches.suspend_under(&root);
        assert_eq!(suspended.len(), 1);
        fs::rename(&root, &renamed)?;
        fs::rename(&renamed, &root)?;
        watches.resume(&suspended);
        watches.release(&root);
        Ok(())
    }

    fn search_with(
        root: &Path,
        term: &str,
        options: SearchOptions,
        overrides: &HashMap<String, String>,
    ) -> Result<SearchResult> {
        let generation = AtomicU64::new(1);
        search_folder_with_options(root, term, &options, overrides, 1, &generation, |_| Ok(()))
    }

    #[test]
    fn options_control_case_regex_whole_word_and_extensions() -> Result<()> {
        let root = tempfile::tempdir()?;
        fs::write(root.path().join("one.md"), "Cat\ncat\nconcatenate\n")?;
        fs::write(root.path().join("two.txt"), "dog cat\n")?;
        let empty = HashMap::new();

        let all = search_with(root.path(), "cat", SearchOptions::default(), &empty)?;
        // Every line that contains the letters, in either case, in both files.
        assert_eq!(all.hits.len(), 4);

        let cased = search_with(
            root.path(),
            "cat",
            SearchOptions {
                case_sensitive: true,
                ..SearchOptions::default()
            },
            &empty,
        )?;
        assert_eq!(cased.hits.len(), 3, "only the lowercase occurrences match");
        assert!(cased
            .hits
            .iter()
            .all(|hit| !(hit.relative == Path::new("one.md") && hit.line == 1)));

        let whole = search_with(
            root.path(),
            "cat",
            SearchOptions {
                whole_word: true,
                ..SearchOptions::default()
            },
            &empty,
        )?;
        assert_eq!(whole.hits.len(), 3, "concatenate is not a whole word");
        assert!(whole.hits.iter().all(|hit| hit.line != 3));

        let regex_hit = search_with(
            root.path(),
            "c.t",
            SearchOptions {
                regex: true,
                case_sensitive: true,
                ..SearchOptions::default()
            },
            &empty,
        )?;
        // Lowercase `cat` in both files, plus `cat` inside `concatenate`; `Cat` is excluded.
        assert_eq!(regex_hit.hits.len(), 3);
        assert!(regex_hit
            .hits
            .iter()
            .all(|hit| !(hit.relative == Path::new("one.md") && hit.line == 1)));

        let markdown = search_with(
            root.path(),
            "cat",
            SearchOptions {
                extensions: Some(vec!["md".into()]),
                ..SearchOptions::default()
            },
            &empty,
        )?;
        assert_eq!(markdown.hits.len(), 3);
        assert!(markdown
            .hits
            .iter()
            .all(|hit| hit.relative == Path::new("one.md")));
        Ok(())
    }

    #[test]
    fn unsaved_overrides_win_over_the_older_copy_on_disk() -> Result<()> {
        let root = tempfile::tempdir()?;
        fs::create_dir(root.path().join("卷一"))?;
        fs::write(root.path().join("卷一").join("章.md"), "磁盘旧稿")?;
        let mut overrides = HashMap::new();
        overrides.insert("卷一/章.md".to_owned(), "内存新稿".to_owned());
        let generation = AtomicU64::new(1);

        let stale = search_folder_with_options(
            root.path(),
            "旧稿",
            &SearchOptions::default(),
            &overrides,
            1,
            &generation,
            |_| Ok(()),
        )?;
        assert!(stale.hits.is_empty(), "the disk copy must not be searched");

        let fresh = search_folder_with_options(
            root.path(),
            "新稿",
            &SearchOptions::default(),
            &overrides,
            1,
            &generation,
            |_| Ok(()),
        )?;
        assert_eq!(fresh.hits.len(), 1);
        assert_eq!(fresh.hits[0].relative, Path::new("卷一").join("章.md"));
        Ok(())
    }

    #[test]
    fn an_invalid_pattern_is_an_error_rather_than_a_panic() -> Result<()> {
        let root = tempfile::tempdir()?;
        fs::write(root.path().join("a.txt"), "text")?;
        let invalid = SearchOptions {
            regex: true,
            ..SearchOptions::default()
        };
        for term in ["(", "[z-a]", "*"] {
            let result = search_with(root.path(), term, invalid.clone(), &HashMap::new());
            assert!(result.is_err(), "{term:?} must be rejected");
        }
        // A literal `(` is escaped and simply finds nothing.
        assert!(
            search_with(root.path(), "(", SearchOptions::default(), &HashMap::new())?
                .hits
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn replacements_keep_encodings_line_endings_and_refuse_escape_paths() -> Result<()> {
        use crate::text::Encoding;

        let root = tempfile::tempdir()?;
        let gb_path = root.path().join("gb.txt");
        fs::write(&gb_path, b"\xd6\xd0\xce\xc4\r\n")?;
        let utf16_path = root.path().join("utf16.txt");
        let mut utf16 = vec![0xff, 0xfe];
        utf16.extend("中文\r\n".encode_utf16().flat_map(u16::to_le_bytes));
        fs::write(&utf16_path, &utf16)?;
        let crlf_path = root.path().join("crlf.txt");
        fs::write(&crlf_path, "旧\r\n行\r\n")?;

        let options = SearchOptions::default();
        let chinese = compile_pattern("中", &options)?;
        for (path, expected, ending) in [
            (&gb_path, Encoding::Gb18030, b"\r\n".as_slice()),
            (&utf16_path, Encoding::Utf16Le, b"\r\x00\n\x00".as_slice()),
        ] {
            let text = Text::read(&fs::read(path)?)?;
            assert_eq!(text.encoding, expected, "{}", path.display());
            let (body, count) = replace_matches(&chinese, &text.body, "泉", true);
            assert_eq!(count, 1);
            let written = text.encode(&body)?;
            let reread = Text::read(&written)?;
            assert_eq!(reread.encoding, expected, "{}", path.display());
            assert_eq!(reread.body, "泉文\n", "{}", path.display());
            assert!(
                written.ends_with(ending),
                "{} lost its CRLF ending",
                path.display()
            );
            assert_ne!(
                written,
                fs::read(path)?,
                "{} must really change",
                path.display()
            );
        }

        let plain = Text::read(&fs::read(&crlf_path)?)?;
        assert_eq!(plain.body, "旧\n行\n");
        let old = compile_pattern("旧", &options)?;
        let (body, count) = replace_matches(&old, &plain.body, "新", true);
        assert_eq!(count, 1);
        assert_eq!(plain.encode(&body)?, "新\r\n行\r\n".as_bytes());
        // A literal replacement never expands `$1`; a regex search does.
        let (verbatim, _) = replace_matches(&old, &plain.body, "$1", true);
        assert_eq!(verbatim, "$1\n行\n");
        let grouped = SearchOptions {
            regex: true,
            ..SearchOptions::default()
        };
        let capture = compile_pattern("(旧)", &grouped)?;
        let (expanded, _) = replace_matches(&capture, &plain.body, "[$1]", false);
        assert_eq!(expanded, "[旧]\n行\n");

        for relative in ["../outside.txt", "..\\outside.txt", "C:\\Windows\\win.txt"] {
            assert!(
                document_in_folder(root.path(), Path::new(relative)).is_err(),
                "{relative:?} must be refused"
            );
        }
        Ok(())
    }

    #[test]
    fn line_scoped_replace_and_regex_whole_word_match_search_semantics() -> Result<()> {
        let todo = compile_pattern(
            "^TODO",
            &SearchOptions {
                regex: true,
                ..SearchOptions::default()
            },
        )?;
        let (replaced_todo, todo_count) =
            replace_matches(&todo, "TODO one\nok\nTODO two", "DONE", false);
        assert_eq!(todo_count, 2);
        assert_eq!(replaced_todo, "DONE one\nok\nDONE two");

        let spaces = compile_pattern(
            r"\s+",
            &SearchOptions {
                regex: true,
                ..SearchOptions::default()
            },
        )?;
        let (replaced_spaces, space_count) =
            replace_matches(&spaces, "a  b\nc   d\n\ne", "-", false);
        assert_eq!(space_count, 2);
        assert_eq!(replaced_spaces, "a-b\nc-d\n\ne");

        let group_word = compile_pattern(
            "(foo|bar)",
            &SearchOptions {
                regex: true,
                whole_word: true,
                ..SearchOptions::default()
            },
        )?;
        let (replaced_group, group_count) =
            replace_matches(&group_word, "foo foobar xbar bar", "[$1]", false);
        assert_eq!(group_count, 2);
        assert_eq!(replaced_group, "[foo] foobar xbar [bar]");
        Ok(())
    }
}
