//! Workspace folders: binding, scanning, watching, searching, path dialogs, and opening paths
//! that arrive from the shell.
use super::{documents::edit_window, Ipc};
use crate::{
    error::{Error, Result},
    events::emit::{emit_metadata, emit_reload, with_library},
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
use tauri::{ipc::Channel, AppHandle, Manager, WebviewWindow};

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
    if trimmed.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return Err(Error::validation(
            "A link cannot contain whitespace or control characters",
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
    Command::new("explorer.exe")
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
    target_window: Option<String>,
) -> Ipc<i64> {
    windows::require_app_window(&window)?;
    let label = window.label().to_owned();
    // A main editor creates the file in its own folder; the directory panel names or follows one.
    let id = if windows::is_main_editor(&label) {
        label
    } else {
        editor_target(app.clone(), target_window).await?
    };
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
    let mut dialog = rfd::AsyncFileDialog::new().set_directory(dir);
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

/// The main editor a panel acts on: the one it named, or the editor that last had focus.
async fn editor_target(app: AppHandle, requested: Option<String>) -> Ipc<String> {
    with_library(app, move |app, _, Session { db, .. }| {
        if let Some(requested) = requested {
            if !windows::is_main_editor(&requested) {
                return Err("The target must be a main editor window".into());
            }
            session::require(db, &requested)?;
            return Ok(requested);
        }
        windows::active_context(app, db)?
            .map(|context| context.window_id)
            .ok_or_else(|| Error::from("No editor window is available"))
    })
    .await
}

/// The folder a tool panel should read, resolved from the editor it follows.
async fn target_folder(app: AppHandle, target: String) -> Ipc<Option<PathBuf>> {
    with_library(app, move |_, _, Session { db, .. }| {
        Ok(session::require(db, &target)?.folder)
    })
    .await
}

fn relative_path(root: &Path, path: &Path) -> Result<String> {
    let root = dunce::canonicalize(root)?;
    let path = dunce::canonicalize(path)?;
    let relative = path
        .strip_prefix(&root)
        .map_err(|_| "Path is outside the workspace folder")?;
    Ok(relative.to_string_lossy().replace('\\', "/"))
}

/// Scan the folder bound to a main editor, so `tool-dir` can show the same tree as the overlay.
#[tauri::command(rename_all = "snake_case")]
pub async fn scan_folder_for_window(
    app: AppHandle,
    window: WebviewWindow,
    window_id: Option<String>,
) -> Ipc<Folder> {
    windows::require_app_window(&window)?;
    let target = editor_target(app.clone(), window_id).await?;
    let Some(folder) = target_folder(app, target).await? else {
        return Ok(Folder::unbound());
    };
    Ok(
        tauri::async_runtime::spawn_blocking(move || folders::scan_folder(&folder))
            .await
            .expect("folder scanner aborted"),
    )
}

/// Wait for the next change of the folder bound to a main editor. `None` means the editor has
/// no folder, so there is nothing to watch.
#[tauri::command(rename_all = "snake_case")]
pub async fn wait_folder_change_for_window(
    app: AppHandle,
    window: WebviewWindow,
    window_id: Option<String>,
    after: Option<u64>,
) -> Ipc<Option<u64>> {
    windows::require_app_window(&window)?;
    let target = editor_target(app.clone(), window_id).await?;
    let Some(folder) = target_folder(app.clone(), target).await? else {
        return Ok(None);
    };
    Ok(app
        .state::<WorkspaceWatch>()
        .wait_folder_change(&folder, after)
        .await)
}

/// Open a file the directory panel found directly in a main editor and focus it.
#[tauri::command(rename_all = "snake_case")]
pub async fn open_file_in_editor(
    app: AppHandle,
    window: WebviewWindow,
    target_window: Option<String>,
    path: Option<String>,
    relative: Option<String>,
    doc_id: Option<i64>,
) -> Ipc<i64> {
    windows::require_app_window(&window)?;
    let target = editor_target(app.clone(), target_window).await?;
    let focus = target.clone();
    let (doc, tab) = with_library(app.clone(), move |app, _, Session { db, tracked }| {
        app.state::<lifecycle::Coordinator>().ensure_idle()?;
        let doc = match (doc_id, path, relative) {
            (Some(doc), _, _) => {
                tracked.track(db, doc)?;
                doc
            }
            (None, Some(path), _) => {
                let path = dunce::canonicalize(PathBuf::from(path))?;
                let file = files::open_disk_file(db, tracked, &path)?;
                emit_reload(app, db, &file)?;
                file.id
            }
            (None, None, Some(relative)) => {
                let root = workspace(db, &target)?;
                let path = folders::document_in_folder(&root, Path::new(&relative))?;
                let file = files::open_disk_file(db, tracked, &path)?;
                emit_reload(app, db, &file)?;
                file.id
            }
            (None, None, None) => return Err("No file was given".into()),
        };
        let layout = windows::attach_document(app, db, &target, doc, false)?;
        Ok((doc, layout.active_tab.ok_or("The opened tab is missing")?))
    })
    .await?;
    windows::on_main(&app, move |app| windows::focus_document(app, &focus, doc)).await?;
    Ok(tab)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn create_directory_in_folder(
    app: AppHandle,
    window: WebviewWindow,
    name: String,
    relative_parent: Option<String>,
    target_window: Option<String>,
) -> Ipc<String> {
    windows::require_app_window(&window)?;
    let target = editor_target(app.clone(), target_window).await?;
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
    target_window: Option<String>,
) -> Ipc<String> {
    windows::require_app_window(&window)?;
    let target = editor_target(app.clone(), target_window).await?;
    with_library(app, move |app, _, Session { db, tracked }| {
        app.state::<lifecycle::Coordinator>().ensure_idle()?;
        let root = workspace(db, &target)?;
        let change =
            files::rename_workspace_path(db, tracked, &root, Path::new(&relative), &new_name)?;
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
    target_window: Option<String>,
) -> Ipc<String> {
    windows::require_app_window(&window)?;
    let target = editor_target(app.clone(), target_window).await?;
    with_library(app, move |app, _, Session { db, tracked }| {
        app.state::<lifecycle::Coordinator>().ensure_idle()?;
        let root = workspace(db, &target)?;
        let change = files::move_workspace_path(
            db,
            tracked,
            &root,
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
    target_window: Option<String>,
) -> Ipc<()> {
    windows::require_app_window(&window)?;
    let target = editor_target(app.clone(), target_window).await?;
    with_library(app, move |app, _, Session { db, tracked }| {
        app.state::<lifecycle::Coordinator>().ensure_idle()?;
        let root = workspace(db, &target)?;
        files::delete_workspace_path(
            db,
            tracked,
            &root,
            Path::new(&relative),
            Path::new(&expected_path),
        )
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
