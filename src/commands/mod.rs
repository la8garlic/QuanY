//! QuanY v2 IPC. Arguments and payload fields use snake_case. Text edits are UTF-16
//! ranges relative to base_version, ordered by offset. Filesystem paths are absolute
//! unless named relative. Geometry and drop coordinates use physical screen pixels.
//!
//! Before window_bootstrap, subscribe to window-session-changed, doc-patched,
//! doc-reloaded, doc-meta-changed, prefs-changed, tab-merge-preview and the two
//! window-flush events. Freeze editing on window-flush-request, await outstanding
//! stage_document calls, then acknowledge_window_flush. Resume on the matching
//! window-flush-finished (whose payload is the request ID). On doc-reloaded, read
//! the current document and reconcile any edits still local to the WebView.
//! Await staging before closing, detaching or transferring a tab.
//!
//! Every `#[tauri::command]` in here is a five-to-twenty-line adapter and nothing else: check the
//! window label, hop to the main thread when a native window is involved, call one domain
//! service, map the error. The domains themselves live in `crate::{files, folders, storage,
//! windows, events, db}`; if a command starts to grow a business rule, that rule belongs in the
//! domain and not in this layer. They are split by area:
//!
//! | module | commands |
//! | --- | --- |
//! | [`documents`] | document reads, staging, publishing, disk reconciliation, revisions |
//! | [`windows`] | window and tab lifecycle, layout snapshots, flush/exit handshake |
//! | [`workspace`] | workspace folders, scanning, watching, searching, path dialogs |
//! | [`prefs`] | preferences, recently-used list, external status slots |
//! | [`appearance`] | font families and themes |
//! | [`assets`] | document images and Explorer reveal |
//! | [`pipe`] | the external pipes a selection can be sent through |
mod appearance;
mod assets;
mod documents;
mod pipe;
mod prefs;
mod windows;
mod workspace;

pub use appearance::{
    export_theme_template, list_system_fonts, list_themes, open_themes_dir, reload_themes,
};
pub use assets::{open_data_dir, open_document_location, read_document_asset, save_document_image};
pub use documents::{
    adjacent_document, bookmark_tab, classify_dropped_paths, convert_document_utf8,
    create_revision, delete_document_permanently, follow_document_path, list_documents,
    list_revisions, open_document, open_existing_document, overwrite_document_to_disk,
    publish_document, publish_named_draft, read_document, read_revision, reload_document_from_disk,
    rename_document_file, stage_document,
};
pub use pipe::{list_external_pipes, run_external_pipe};
pub use prefs::{list_external_status, list_prefs, record_recent_document, set_pref};
pub use windows::{
    acknowledge_window_flush, activate_tab, cancel_tab_drop, clone_tab, close_aux_window,
    close_editor_window, close_tab, create_scratch, delete_layout_snapshot, detach_tab,
    focus_window_document, get_active_editor_context, get_cached_outline, get_reference_card,
    jump_window_line, list_aux_windows, list_layout_snapshots, list_windows, merge_all_windows,
    move_tab, new_standalone_window, open_reference_card, open_reference_window, open_settings,
    open_tool_window, probe_tab_drop, publish_outline, reopen_last_closed, request_app_exit,
    reset_pure_layout, restore_layout_snapshot, save_layout_snapshot, set_tab_read_only,
    set_window_pinned, summon_all_editors, summon_main, transfer_tab, window_bootstrap,
    window_first_frame,
};
pub use workspace::{
    cancel_folder_search, choose_document_path, choose_folder, create_directory_in_folder,
    create_file_in_folder, delete_workspace_path, move_workspace_path, open_external_url,
    open_file_in_editor, open_paths, open_workspace_document, rename_workspace_path, scan_folder,
    scan_folder_for_window, search_folder_contents, set_workspace_folder, wait_folder_change,
    wait_folder_change_for_window,
};

// `#[tauri::command]` also emits hidden symbols next to each function (the `__cmd__*` handler and
// its `__tauri_command_name_*` companion). `generate_handler!` in `main` reaches for
// `commands::<name>`, so those generated symbols have to surface here too. A glob re-export does
// it in one line and loses nothing: explicit re-exports always win over a glob, so the list above
// stays the readable description of this module's surface.
#[doc(hidden)]
pub use {appearance::*, assets::*, documents::*, pipe::*, prefs::*, windows::*, workspace::*};

use crate::{
    error::{Error, Result},
    events::emit::with_library,
    storage::Session,
    // `windows` is already this module's own child, so the crate-wide one needs another name.
    windows::{self as win, session},
};
use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};
use tauri::AppHandle;

type Ipc<T> = std::result::Result<T, String>;

/// The main editor a panel or a secondary window acts on: the one it named, or the editor that
/// last had focus. Tool panels call this so a `target_window` of `None` follows the user.
pub(super) async fn editor_target(app: AppHandle, requested: Option<String>) -> Ipc<String> {
    with_library(app, move |app, _, Session { db, .. }| {
        if let Some(requested) = requested {
            if !win::is_main_editor(&requested) {
                return Err(Error::from("The target must be a main editor window"));
            }
            session::require(db, &requested)?;
            return Ok(requested);
        }
        win::active_context(app, db)?
            .map(|context| context.window_id)
            .ok_or_else(|| Error::from("No editor window is available"))
    })
    .await
}

/// Reveal a path in Explorer, optionally selecting it, without ever waiting on the shell.
pub(super) fn explorer(path: &Path, select: bool) -> Result<()> {
    let root = env::var_os("SystemRoot").ok_or("SystemRoot is not set")?;
    let mut command = Command::new(PathBuf::from(root).join("explorer.exe"));
    if select {
        let mut argument = std::ffi::OsString::from("/select,");
        argument.push(path);
        command.arg(argument);
    } else {
        command.arg(path);
    }
    command.spawn()?;
    Ok(())
}
