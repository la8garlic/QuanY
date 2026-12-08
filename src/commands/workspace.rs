//! Workspace folders: binding, scanning, watching, searching, path dialogs, and opening paths
//! that arrive from the shell.
use super::{documents::edit_window, Ipc};
use crate::{
    error::{Error, Result},
    events::emit::{emit_metadata, with_library},
    files,
    folders::{self, Folder, SearchHit, SearchResult, WorkspaceWatch},
    format,
    storage::{self, Session},
    windows::{
        self, lifecycle,
        session::{self, WindowSession},
        WindowManager,
    },
};
use rusqlite::Connection;
use std::{
    path::{Path, PathBuf},
    process::Command,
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

/// Open a link in the user's default browser. The URL is validated here and passed to Explorer
/// as one argument of one process, so it never goes through a shell or a command line.
#[tauri::command(rename_all = "snake_case")]
pub async fn open_external_url(window: WebviewWindow, url: String) -> Ipc<()> {
    windows::require_app_window(&window)?;
    let url = validate_external_url(&url).map_err(|error| error.to_string())?;
    // Resolve Explorer from %SystemRoot% instead of trusting the PATH: a hijacked search order
    // would otherwise let any directory drop its own `explorer.exe` in front of the real one.
    let root = std::env::var_os("SystemRoot").ok_or("SystemRoot is not set")?;
    Command::new(PathBuf::from(root).join("explorer.exe"))
        .arg(url)
        .spawn()
        .map(|_| ())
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
    Ok(
        tauri::async_runtime::spawn_blocking(move || folders::scan_folder(&folder))
            .await
            .expect("folder scanner aborted"),
    )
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

#[tauri::command(rename_all = "snake_case")]
pub async fn search_folder_contents(
    app: AppHandle,
    window: WebviewWindow,
    term: String,
    on_hit: Channel<SearchHit>,
) -> Ipc<SearchResult> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    let generation = app.state::<WindowManager>().search_generation(&id);
    let request = generation.fetch_add(1, Ordering::AcqRel) + 1;
    let folder = current_folder(app, id).await?;
    tauri::async_runtime::spawn_blocking(move || {
        folders::search_folder_contents(&folder, &term, request, &generation, |hit| {
            on_hit.send(hit.clone())?;
            Ok(())
        })
        .map_err(|error| error.to_string())
    })
    .await
    .expect("folder search aborted")
}

#[tauri::command(rename_all = "snake_case")]
pub fn cancel_folder_search(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    windows::require_editor(&window)?;
    app.state::<WindowManager>().cancel_search(window.label());
    Ok(())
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
    with_library(app, move |app, _, Session { db, tracked }| {
        app.state::<lifecycle::Coordinator>().ensure_idle()?;
        let root = workspace(db, &target)?;
        let _watch_guard = WatchSuspendGuard::new(app, &root, &relative);
        let change =
            files::rename_workspace_path(db, tracked, &root, Path::new(&relative), &new_name)?;
        drop(_watch_guard);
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
    with_library(app, move |app, _, Session { db, tracked }| {
        app.state::<lifecycle::Coordinator>().ensure_idle()?;
        let root = workspace(db, &target)?;
        let _watch_guard = WatchSuspendGuard::new(app, &root, &relative);
        let change = files::move_workspace_path(
            db,
            tracked,
            &root,
            Path::new(&relative),
            target_dir.as_deref().map(Path::new),
        )?;
        drop(_watch_guard);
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
    with_library(app, move |app, _, Session { db, tracked }| {
        app.state::<lifecycle::Coordinator>().ensure_idle()?;
        let root = workspace(db, &target)?;
        let _watch_guard = WatchSuspendGuard::new(app, &root, &relative);
        // The viewport rows are dropped by the cascading delete, so the windows that have to be
        // told to fall back to a sibling tab must be collected *before* anything is removed.
        let affected = match folders::path_in_folder(&root, Path::new(&relative))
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
            &root,
            Path::new(&relative),
            Path::new(&expected_path),
        )? {
            drop(_watch_guard);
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
