//! Workspace folders: binding, scanning, watching, searching, path dialogs, and opening paths
//! that arrive from the shell.
use super::{documents::edit_window, Ipc};
use crate::{
    archive, chunks,
    db::documents::{self as doc_repo, OpenAccess},
    error::{Error, Result},
    events::emit::{emit_document_reload, emit_metadata, publish_with_events, with_library},
    files,
    folders::{self, Folder, SearchHit, SearchOptions, SearchResult, WorkspaceWatch},
    format,
    storage::{self, Library, Session},
    text::Text,
    tracking::{self, TrackedFiles},
    windows::{
        self, lifecycle,
        session::{self, WindowSession},
        WindowManager,
    },
};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::Ordering,
};
use tauri::{ipc::Channel, AppHandle, Emitter, Manager, WebviewWindow};

/// The longest link this build will ever hand to the shell.
const URL_LIMIT: usize = 2048;

/// The only thing that may reach the shell: an `http(s)` URL with no whitespace and no control
/// character, so nothing can be smuggled past the scheme check as a second argument.
pub fn validate_external_url(url: &str) -> Result<&str> {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err(Error::validation(
            "Only an http:// or https:// link can be opened",
        ));
    }
    if trimmed.is_empty() || trimmed.len() > URL_LIMIT {
        return Err(Error::validation(format!(
            "A link must be 1 to {URL_LIMIT} characters long"
        )));
    }
    if trimmed
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(Error::validation(
            "A link cannot contain whitespace or control characters",
        ));
    }
    // The prefix checks above only look at text; parsing proves it really is a URL with a host,
    // so `http:\\evil` or `https:///path` can never reach the shell as a bare path.
    let parsed = tauri::Url::parse(trimmed)
        .map_err(|_| Error::validation("A link must be a valid http:// or https:// URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(Error::validation(
            "Only an http:// or https:// link with a host can be opened",
        ));
    }
    Ok(trimmed)
}

/// Open a link in the user's default browser via `ShellExecuteW`. The URL is validated here and
/// handed straight to the Windows Shell protocol handler, avoiding both command-shell injection
/// and `explorer.exe`'s broken parsing of query strings (`?` / `=`).
#[tauri::command(rename_all = "snake_case")]
pub async fn open_external_url(window: WebviewWindow, url: String) -> Ipc<()> {
    windows::require_app_window(&window)?;
    let url = validate_external_url(&url)
        .map(str::to_owned)
        .map_err(|error| error.to_string())?;
    tauri::async_runtime::spawn_blocking(move || crate::association::shell_open_uri(&url))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn open_paths(
    app: AppHandle,
    window: WebviewWindow,
    paths: Vec<PathBuf>,
) -> Ipc<Vec<String>> {
    windows::require_editor(&window)?;
    windows::open_paths(&app, paths, windows::OpenOptions::default())
        .await
        .map(|opened| opened.into_iter().map(|path| path.window_id).collect())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn set_workspace_folder(
    app: AppHandle,
    window: WebviewWindow,
    folder: Option<PathBuf>,
) -> Ipc<WindowSession> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    windows::on_main(&app, move |app| windows::bind_folder(app, &id, folder)).await
}

fn workspace(db: &Connection, id: &str) -> Result<PathBuf> {
    session::require(db, id)?
        .folder
        .ok_or("Bind a workspace folder first".into())
}

fn require_workspace_root(db: &Connection, id: &str, root: &Path) -> Result<()> {
    if !folders::same_path_ci(&workspace(db, id)?, root) {
        return Err(Error::validation(
            "The workspace folder changed during the operation",
        ));
    }
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn create_file_in_folder(
    app: AppHandle,
    window: WebviewWindow,
    name: String,
    relative_dir: Option<PathBuf>,
) -> Ipc<i64> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    with_library(app, move |app, _, Session { db, tracked }| {
        app.state::<lifecycle::Coordinator>().ensure_idle()?;
        let root = workspace(db, &id)?;
        let folder = match relative_dir {
            Some(relative) => folders::directory_in_folder(&root, &relative)?,
            None => root,
        };
        let doc_id = files::create_file_in_folder(db, tracked, &folder, &name)?;
        let layout = windows::attach_document(app, db, &id, doc_id, false)?;
        Ok(layout.active_tab.expect("an attached document is active"))
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn open_workspace_document(
    app: AppHandle,
    window: WebviewWindow,
    relative: PathBuf,
    read_only: bool,
) -> Ipc<i64> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    with_library(app, move |app, _, state| {
        let path = folders::document_in_folder(&workspace(&state.db, &id)?, &relative)?;
        edit_window(app, state, &id, &path, read_only)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn scan_folder(app: AppHandle, window: WebviewWindow) -> Ipc<Folder> {
    windows::require_editor(&window)?;
    let folder = current_folder(app, window.label().to_owned()).await?;
    tauri::async_runtime::spawn_blocking(move || folders::scan_folder(&folder))
        .await
        .map_err(|error| error.to_string())
}

async fn current_folder(app: AppHandle, id: String) -> Ipc<PathBuf> {
    with_library(app, move |_, _, Session { db, .. }| workspace(db, &id)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn wait_folder_change(
    app: AppHandle,
    window: WebviewWindow,
    after: Option<u64>,
) -> Ipc<Option<u64>> {
    windows::require_editor(&window)?;
    let folder = current_folder(app.clone(), window.label().to_owned()).await?;
    Ok(app
        .state::<WorkspaceWatch>()
        .wait_folder_change(&folder, after)
        .await)
}

/// Every unsaved body (`pending = 1`) that lives under `root`, keyed by its normalised relative
/// path, so a folder search reads the copy the reader is actually looking at.
fn pending_overrides(db: &Connection, root: &Path) -> Result<HashMap<String, String>> {
    let mut overrides = HashMap::new();
    for document in storage::list_documents(db)? {
        if !document.pending {
            continue;
        }
        let Some(path) = document.path else {
            continue;
        };
        let path = PathBuf::from(path);
        let Some(relative) = folders::strip_prefix_ci(&path, root) else {
            continue;
        };
        if relative.as_os_str().is_empty() {
            continue;
        }
        overrides.insert(
            folders::override_key(&relative),
            chunks::read_body(db, document.id)?,
        );
    }
    Ok(overrides)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn search_folder_contents(
    app: AppHandle,
    window: WebviewWindow,
    term: String,
    on_hit: Channel<SearchHit>,
    options: Option<SearchOptions>,
) -> Ipc<SearchResult> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    let generation = app.state::<WindowManager>().search_generation(&id);
    let request = generation.fetch_add(1, Ordering::AcqRel) + 1;
    let overrides_request = id;
    let (folder, overrides) = with_library(app, move |_, _, Session { db, .. }| {
        let root = workspace(db, &overrides_request)?;
        let overrides = pending_overrides(db, &root)?;
        Ok((root, overrides))
    })
    .await?;
    let options = options.unwrap_or_default();
    tauri::async_runtime::spawn_blocking(move || {
        folders::search_folder_with_options(
            &folder,
            &term,
            &options,
            &overrides,
            request,
            &generation,
            |hit| {
                on_hit.send(hit.clone())?;
                Ok(())
            },
        )
        .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
pub fn cancel_folder_search(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    windows::require_editor(&window)?;
    app.state::<WindowManager>().cancel_search(window.label());
    Ok(())
}

#[derive(Clone, Debug, Deserialize)]
pub struct FolderReplaceRequest {
    pub term: String,
    pub replacement: String,
    #[serde(default)]
    pub options: SearchOptions,
    /// Exactly the relative paths the reader ticked in the result list: a replacement never
    /// touches a file that is not named here.
    pub relative_paths: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct FolderReplaceFileResult {
    pub relative: String,
    pub replacements: usize,
    pub doc_id: Option<i64>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct FolderReplaceReport {
    pub files_changed: usize,
    pub total_replacements: usize,
    pub results: Vec<FolderReplaceFileResult>,
}

struct DiskReplacement {
    text: Text,
    body: String,
    encoded: Vec<u8>,
    replacements: usize,
    original_len: u64,
    original_modified: std::time::SystemTime,
}

struct ReplaceSpec<'a> {
    regex: &'a regex::Regex,
    replacement: &'a str,
    literal: bool,
}

/// Decode one disk file with its own encoding, replace matches, and encode back with the same
/// encoding and line endings. Returns `None` when nothing matched.
fn replace_file_on_disk(path: &Path, spec: &ReplaceSpec<'_>) -> Result<Option<DiskReplacement>> {
    let file = File::open(path)?;
    let before = file.metadata()?;
    let original_len = before.len();
    let original_modified = before.modified()?;
    let mut bytes = Vec::new();
    // Bound the read itself: a file that grows after `metadata` must not be pulled in whole.
    file.take(folders::MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > folders::MAX_FILE_BYTES {
        return Err(Error::validation(
            "The file is too large to search and replace in",
        ));
    }
    let after = std::fs::metadata(path)?;
    if after.len() != original_len || after.modified()? != original_modified {
        return Err(Error::validation(
            "The file changed while it was being replaced",
        ));
    }
    let text = Text::read(&bytes)?;
    let (body, replacements) =
        folders::replace_matches(spec.regex, &text.body, spec.replacement, spec.literal);
    if replacements == 0 {
        return Ok(None);
    }
    let encoded = text.encode(&body)?;
    let body = body.into_owned();
    Ok(Some(DiskReplacement {
        text,
        body,
        encoded,
        replacements,
        original_len,
        original_modified,
    }))
}

fn stage_disk_replacement(
    path: &Path,
    replacement: &DiskReplacement,
) -> Result<tempfile::NamedTempFile> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::validation("The file has no parent directory"))?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(&replacement.encoded)?;
    temp.as_file().sync_all()?;
    Ok(temp)
}

fn persist_staged_replacement(
    path: &Path,
    original_len: u64,
    original_modified: std::time::SystemTime,
    temp: tempfile::NamedTempFile,
) -> Result<()> {
    let original = files::open_for_read(path)?;
    check_replacement_source(&original, original_len, original_modified)?;
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn check_replacement_source(
    original: &File,
    original_len: u64,
    original_modified: std::time::SystemTime,
) -> Result<()> {
    let metadata = original.metadata()?;
    if metadata.len() != original_len || metadata.modified()? != original_modified {
        return Err(Error::validation(
            "The file changed before the replacement could be saved",
        ));
    }
    Ok(())
}

/// Rewrite one unopened tracked file while serializing its file and SQLite updates under the
/// library lock.
fn commit_disk_replacement(
    db: &mut Connection,
    tracked: &mut TrackedFiles,
    doc_id: i64,
    path: &Path,
    replacement: DiskReplacement,
    temp: tempfile::NamedTempFile,
) -> Result<usize> {
    let DiskReplacement {
        text,
        body,
        encoded,
        replacements,
        original_len,
        original_modified,
    } = replacement;
    let tx = db.transaction()?;
    if doc_repo::find_id_by_path(&tx, path)? != Some(doc_id)
        || doc_repo::check_open_writable(&tx, doc_id)? != OpenAccess::NotOpen
        || doc_repo::is_pending(&tx, doc_id)?
    {
        return Err(Error::validation(
            "Document state changed during replacement; retry the operation",
        ));
    }
    archive::save_body_with_meta(&tx, doc_id, &text.body, "folder-replace", "", false)?;
    chunks::replace_body(&tx, doc_id, &body)?;
    doc_repo::clear_stage_receipt(&tx, doc_id)?;
    doc_repo::rebind(&tx, doc_id, path, &encoded, text.encoding)?;
    tx.execute(
        "UPDATE documents SET modified=unixepoch() WHERE id=?1",
        [doc_id],
    )?;
    storage::advance_version(&tx, doc_id, false)?;
    let original = files::open_for_read(path)?;
    check_replacement_source(&original, original_len, original_modified)?;
    let temp = temp.into_temp_path();
    let new_identity = tracking::metadata_handle(&temp)?;
    files::replace_with_backup(path, &temp, original, |_| Ok(tx.commit()?))?;
    tracked.track_file(doc_id, path, new_identity)?;
    Ok(replacements)
}

fn replace_in_relative(
    app: &AppHandle,
    db: &mut Connection,
    tracked: &mut TrackedFiles,
    relative: &str,
    id: i64,
    spec: &ReplaceSpec<'_>,
) -> Result<FolderReplaceFileResult> {
    let unchanged = |doc_id: Option<i64>, replacements: usize| FolderReplaceFileResult {
        relative: relative.to_owned(),
        replacements,
        doc_id,
        error: None,
    };
    let access = doc_repo::check_open_writable(db, id)?;
    let pending = doc_repo::is_pending(db, id)?;
    if access == OpenAccess::NotOpen && !pending {
        return Err(Error::validation(
            "Disk replacement must be prepared outside the library lock",
        ));
    }
    if access == OpenAccess::ReadOnly {
        return Err(Error::validation("Document is read-only"));
    }
    let body = chunks::read_body(db, id)?;
    let (next, replacements) =
        folders::replace_matches(spec.regex, &body, spec.replacement, spec.literal);
    if replacements == 0 {
        return Ok(unchanged(Some(id), 0));
    }
    let (version, external_hold, agent_hold) = {
        let tx = db.transaction()?;
        // A snapshot of the pre-replacement body comes first, so the reader can always compare.
        archive::checkpoint_with_meta(&tx, id, true, "folder-replace", "", false)?;
        chunks::replace_body(&tx, id, &next)?;
        doc_repo::clear_stage_receipt(&tx, id)?;
        doc_repo::mark_pending(&tx, id)?;
        let version = storage::advance_version(&tx, id, false)?;
        let external_hold = doc_repo::has_external_hold(&tx, id)?;
        let agent_hold = doc_repo::agent_write_held(&tx, id)?;
        tx.commit()?;
        (version, external_hold, agent_hold)
    };
    let mut error = None;
    // Write back to disk only when nothing is holding the file: a conflict or an agent hold keeps
    // the replacement in the library, exactly like an ordinary unsaved edit.
    if external_hold {
        error =
            Some("Replaced in editor, but disk write is held by an external conflict".to_owned());
    } else if !agent_hold {
        match publish_with_events(app, db, tracked, id, None, false) {
            Ok(summary) => {
                if summary.pending || doc_repo::has_external_hold(db, id)? {
                    error = Some(
                        "Replaced in editor, but the file on disk has an external conflict"
                            .to_owned(),
                    );
                }
            }
            Err(failure) => error = Some(failure.to_string()),
        }
    }
    // Every open viewport rereads the body the host now holds.
    emit_document_reload(app, db, id, version)?;
    Ok(FolderReplaceFileResult {
        relative: relative.to_owned(),
        replacements,
        doc_id: Some(id),
        error,
    })
}

#[tauri::command(rename_all = "snake_case")]
pub async fn replace_in_folder(
    app: AppHandle,
    window: WebviewWindow,
    request: FolderReplaceRequest,
) -> Ipc<FolderReplaceReport> {
    windows::require_editor(&window)?;
    if request.term.is_empty() {
        return Err("A replacement needs a search term".to_owned());
    }
    if request.replacement.contains('\0') {
        return Err(
            Error::validation("Replacement text must not contain NUL characters").to_string(),
        );
    }
    let replacement = request
        .replacement
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let regex = folders::compile_pattern(&request.term, &request.options)
        .map_err(|error| error.to_string())?;
    let literal = !request.options.regex;
    let relative_paths = request.relative_paths;
    let id = window.label().to_owned();
    tauri::async_runtime::spawn_blocking(move || {
        let library = app.state::<Library>();
        let coordinator = app.state::<lifecycle::Coordinator>();
        let root = library
            .access(|Session { db, .. }| {
                coordinator.ensure_idle()?;
                workspace(db, &id)
            })
            .map_err(|error| error.to_string())?;
        let root = dunce::canonicalize(root).map_err(|error| error.to_string())?;

        let spec = ReplaceSpec {
            regex: &regex,
            replacement: &replacement,
            literal,
        };
        let mut report = FolderReplaceReport {
            files_changed: 0,
            total_replacements: 0,
            results: Vec::with_capacity(relative_paths.len()),
        };
        let mut seen_paths = HashSet::new();
        let mut seen_invalid = HashSet::new();

        for relative in relative_paths {
            // The one boundary check every replacement passes: `..`, absolute paths, drive letters
            // and junctions are refused before anything is read or written.
            let path = match folders::document_in_folder(&root, Path::new(&relative)) {
                Ok(canonical) => {
                    if !seen_paths.insert(folders::root_key(&canonical)) {
                        continue;
                    }
                    canonical
                }
                Err(error) => {
                    if seen_invalid.insert(relative.clone()) {
                        report.results.push(FolderReplaceFileResult {
                            relative,
                            replacements: 0,
                            doc_id: None,
                            error: Some(error.to_string()),
                        });
                    }
                    continue;
                }
            };

            coordinator
                .ensure_idle()
                .map_err(|error| error.to_string())?;
            enum Step {
                Tracked(FolderReplaceFileResult),
                DiskTracked(i64),
                DiskOnly,
            }
            let outcome = library.access(|Session { db, tracked }| {
                coordinator.ensure_idle()?;
                match doc_repo::find_id_by_path(db, &path)? {
                    Some(doc_id)
                        if doc_repo::check_open_writable(db, doc_id)? == OpenAccess::NotOpen
                            && !doc_repo::is_pending(db, doc_id)? =>
                    {
                        Ok(Step::DiskTracked(doc_id))
                    }
                    Some(doc_id) => Ok(Step::Tracked(replace_in_relative(
                        &app, db, tracked, &relative, doc_id, &spec,
                    )?)),
                    None => Ok(Step::DiskOnly),
                }
            });

            let result = match outcome {
                Ok(Step::Tracked(file_result)) => Ok(file_result),
                Ok(Step::DiskTracked(doc_id)) => {
                    replace_file_on_disk(&path, &spec).and_then(|replacement| match replacement {
                        Some(replacement) => {
                            let replacements = replacement.replacements;
                            let temp = stage_disk_replacement(&path, &replacement)?;
                            library
                                .access(|Session { db, tracked }| {
                                    coordinator.ensure_idle()?;
                                    commit_disk_replacement(db, tracked, doc_id, &path, replacement, temp)
                                })
                                .map(|_| FolderReplaceFileResult {
                                    relative: relative.clone(),
                                    replacements,
                                    doc_id: Some(doc_id),
                                    error: None,
                                })
                        }
                        None => Ok(FolderReplaceFileResult {
                            relative: relative.clone(),
                            replacements: 0,
                            doc_id: Some(doc_id),
                            error: None,
                        }),
                    })
                }
                Ok(Step::DiskOnly) => replace_file_on_disk(&path, &spec).and_then(|replaced| {
                    let Some(replaced) = replaced else {
                        return Ok(FolderReplaceFileResult {
                            relative: relative.clone(),
                            replacements: 0,
                            doc_id: None,
                            error: None,
                        });
                    };
                    let replacements = replaced.replacements;
                    let temp = stage_disk_replacement(&path, &replaced)?;
                    library
                        .access(|Session { db, .. }| {
                            coordinator.ensure_idle()?;
                            if doc_repo::find_id_by_path(db, &path)?.is_some() {
                                return Err(Error::validation(
                                    "Document state changed during replacement; retry the operation",
                                ));
                            }
                            persist_staged_replacement(
                                &path,
                                replaced.original_len,
                                replaced.original_modified,
                                temp,
                            )?;
                            Ok(())
                        })
                        .map(|_| FolderReplaceFileResult {
                            relative: relative.clone(),
                            replacements,
                            doc_id: None,
                            error: None,
                        })
                }),
                Err(error) => Err(error),
            };

            match result {
                Ok(file_result) => {
                    if file_result.replacements > 0 {
                        report.files_changed += 1;
                    }
                    report.total_replacements += file_result.replacements;
                    report.results.push(file_result);
                }
                // One unreadable or read-only file must never abort the batch.
                Err(error) => report.results.push(FolderReplaceFileResult {
                    relative,
                    replacements: 0,
                    doc_id: None,
                    error: Some(error.to_string()),
                }),
            }
        }
        Ok(report)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
pub async fn choose_folder(
    window: WebviewWindow,
    directory: Option<PathBuf>,
) -> Ipc<Option<PathBuf>> {
    windows::require_app_window(&window)?;
    let mut dialog = rfd::AsyncFileDialog::new().set_parent(&window);
    if let Some(directory) = directory {
        dialog = dialog.set_directory(directory);
    }
    Ok(dialog
        .pick_folder()
        .await
        .map(|folder| folder.path().to_owned()))
}

#[tauri::command(rename_all = "snake_case")]
pub async fn choose_document_path(
    app: AppHandle,
    window: WebviewWindow,
    save: bool,
    name: Option<String>,
    preferred_format: Option<format::DocumentFormat>,
) -> Ipc<Option<PathBuf>> {
    windows::require_editor(&window)?;
    let dir: PathBuf = with_library(app, |_, _, Session { db, .. }| {
        storage::pref(db, "default_folder")
    })
    .await?;
    let mut dialog = rfd::AsyncFileDialog::new()
        .set_parent(&window)
        .set_directory(dir);
    let preferred = preferred_format.unwrap_or_default();
    let open_filters = format::open_dialog_filters();
    let save_filters = format::save_dialog_filters(preferred);
    let filters: &[_] = if save { &save_filters } else { &open_filters };
    for &(label, extensions) in filters {
        dialog = dialog.add_filter(label, extensions);
    }
    if let Some(name) = name {
        dialog = dialog.set_file_name(name);
    }
    let picked = if save {
        dialog.save_file().await
    } else {
        dialog.pick_file().await
    };
    Ok(picked.map(|file| {
        let path = file.path();
        if save && !format::is_supported_path(path) {
            let mut suffixed = path.as_os_str().to_os_string();
            suffixed.push(".");
            suffixed.push(preferred.extension());
            PathBuf::from(suffixed)
        } else {
            path.to_owned()
        }
    }))
}

fn relative_path(root: &Path, path: &Path) -> Result<String> {
    let root = dunce::canonicalize(root)?;
    let path = dunce::canonicalize(path)?;
    let relative =
        folders::strip_prefix_ci(&path, &root).ok_or("Path is outside the workspace folder")?;
    Ok(relative.to_string_lossy().replace('\\', "/"))
}

struct WatchSuspendGuard<'a> {
    app: &'a AppHandle,
    target: PathBuf,
    workspace_roots: Vec<PathBuf>,
}

impl<'a> WatchSuspendGuard<'a> {
    fn new(app: &'a AppHandle, root: &Path, relative: &str) -> Self {
        let target = folders::path_in_folder(root, Path::new(relative))
            .unwrap_or_else(|_| root.join(relative));
        crate::events::emit::watch(app).suspend_under(&target);
        let workspace_roots = app.state::<WorkspaceWatch>().suspend_under(&target);
        Self {
            app,
            target,
            workspace_roots,
        }
    }
}

impl Drop for WatchSuspendGuard<'_> {
    fn drop(&mut self) {
        self.app
            .state::<WorkspaceWatch>()
            .resume(&self.workspace_roots);
        crate::events::emit::watch(self.app).resume_under(&self.target);
    }
}

#[tauri::command(rename_all = "snake_case")]
pub async fn create_directory_in_folder(
    app: AppHandle,
    window: WebviewWindow,
    name: String,
    relative_parent: Option<String>,
) -> Ipc<String> {
    windows::require_editor(&window)?;
    let target = window.label().to_owned();
    with_library(app, move |_, _, Session { db, .. }| {
        let root = workspace(db, &target)?;
        let parent = match relative_parent {
            Some(relative) => Some(folders::directory_in_folder(&root, Path::new(&relative))?),
            None => None,
        };
        let created = files::create_directory_in_folder(&root, parent.as_deref(), &name)?;
        relative_path(&root, &created)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn rename_workspace_path(
    app: AppHandle,
    window: WebviewWindow,
    relative: String,
    new_name: String,
) -> Ipc<String> {
    windows::require_editor(&window)?;
    let target = window.label().to_owned();
    let window_id = target.clone();
    let root = with_library(app.clone(), move |app, _, Session { db, .. }| {
        app.state::<lifecycle::Coordinator>().ensure_idle()?;
        workspace(db, &target)
    })
    .await?;
    let guard_relative = relative.clone();
    let _watch_guard = WatchSuspendGuard::new(&app, &root, &guard_relative);
    let operation_root = root.clone();
    with_library(app.clone(), move |app, _, Session { db, tracked }| {
        app.state::<lifecycle::Coordinator>().ensure_idle()?;
        require_workspace_root(db, &window_id, &operation_root)?;
        let change = files::rename_workspace_path(
            db,
            tracked,
            &operation_root,
            Path::new(&relative),
            &new_name,
        )?;
        for id in &change.documents {
            emit_metadata(app, db, &storage::document_summary(db, *id)?)?;
        }
        Ok(change.relative.to_string_lossy().replace('\\', "/"))
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn move_workspace_path(
    app: AppHandle,
    window: WebviewWindow,
    relative: String,
    target_dir: Option<String>,
) -> Ipc<String> {
    windows::require_editor(&window)?;
    let target = window.label().to_owned();
    let window_id = target.clone();
    let root = with_library(app.clone(), move |app, _, Session { db, .. }| {
        app.state::<lifecycle::Coordinator>().ensure_idle()?;
        workspace(db, &target)
    })
    .await?;
    let guard_relative = relative.clone();
    let _watch_guard = WatchSuspendGuard::new(&app, &root, &guard_relative);
    let operation_root = root.clone();
    with_library(app.clone(), move |app, _, Session { db, tracked }| {
        app.state::<lifecycle::Coordinator>().ensure_idle()?;
        require_workspace_root(db, &window_id, &operation_root)?;
        let change = files::move_workspace_path(
            db,
            tracked,
            &operation_root,
            Path::new(&relative),
            target_dir.as_deref().map(Path::new),
        )?;
        for id in &change.documents {
            emit_metadata(app, db, &storage::document_summary(db, *id)?)?;
        }
        Ok(change.relative.to_string_lossy().replace('\\', "/"))
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn delete_workspace_path(
    app: AppHandle,
    window: WebviewWindow,
    relative: String,
    expected_path: String,
) -> Ipc<()> {
    windows::require_editor(&window)?;
    let target = window.label().to_owned();
    let window_id = target.clone();
    let root = with_library(app.clone(), move |app, _, Session { db, .. }| {
        app.state::<lifecycle::Coordinator>().ensure_idle()?;
        workspace(db, &target)
    })
    .await?;
    let guard_relative = relative.clone();
    let _watch_guard = WatchSuspendGuard::new(&app, &root, &guard_relative);
    let operation_root = root.clone();
    with_library(app.clone(), move |app, _, Session { db, tracked }| {
        app.state::<lifecycle::Coordinator>().ensure_idle()?;
        require_workspace_root(db, &window_id, &operation_root)?;
        // The viewport rows are dropped by the cascading delete, so the windows that have to be
        // told to fall back to a sibling tab must be collected *before* anything is removed.
        let affected = match folders::path_in_folder(&operation_root, Path::new(&relative))
            .ok()
            .and_then(|path| {
                crate::db::documents::find_id_by_path(db, &path)
                    .ok()
                    .flatten()
            }) {
            Some(id) => session::recipients(db, id)?,
            None => Vec::new(),
        };
        if let Some(deleted_id) = files::delete_workspace_path(
            db,
            tracked,
            &operation_root,
            Path::new(&relative),
            Path::new(&expected_path),
        )? {
            windows::history::forget_document(db, deleted_id);
            app.emit("document-deleted", deleted_id)?;
            for id in affected {
                windows::emit_session(app, &session::require(db, &id)?)?;
            }
        }
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A web link is the only thing the shell is ever handed, whatever else is asked for.
    #[test]
    fn only_http_urls_pass() {
        assert_eq!(
            validate_external_url("https://example.com/a?b=c#d").expect("an https link"),
            "https://example.com/a?b=c#d"
        );
        assert_eq!(
            validate_external_url("  http://example.com  ").expect("a trimmed http link"),
            "http://example.com"
        );
        // The scheme check ignores case, and the rest of the URL is kept verbatim.
        assert_eq!(
            validate_external_url("HTTPS://Example.com/Path").expect("an upper-case scheme"),
            "HTTPS://Example.com/Path"
        );
        for refused in [
            "javascript:alert(1)",
            "file:///C:/Windows/System32",
            "cmd:/c del",
            "data:text/html,<script>",
            "explorer.exe",
            "https:",
            "",
        ] {
            assert!(
                validate_external_url(refused).is_err(),
                "{refused} must be refused"
            );
        }
    }

    /// Whitespace and control characters are how a second argument would be smuggled in.
    #[test]
    fn a_url_must_be_one_clean_argument() {
        for refused in [
            "https://example.com/a b",
            "https://example.com/a\tb",
            "https://example.com/a\r\nb",
            "https://example.com/a\nb",
            "https://example.com/a\u{0}b",
            "https://example.com/a\u{7}b",
        ] {
            assert!(
                validate_external_url(refused).is_err(),
                "{refused:?} must be refused"
            );
        }
    }

    /// A link longer than the limit is refused rather than truncated into something else.
    #[test]
    fn a_url_has_a_length_limit() {
        let long = format!("https://example.com/{}", "a".repeat(URL_LIMIT));
        assert!(validate_external_url(&long).is_err());
        let edge = format!("https://example.com/{}", "a".repeat(URL_LIMIT - 20));
        assert_eq!(edge.len(), URL_LIMIT);
        assert!(validate_external_url(&edge).is_ok());
    }
}
