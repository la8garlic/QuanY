//! Document assets and shell reveal: Markdown images, pasted screenshots, and opening a path
//! in Explorer.
use super::explorer;
use super::Ipc;
use crate::{
    db::documents,
    events::emit::with_library,
    files, folders,
    storage::Session,
    windows::{
        self,
        session::{self},
    },
};
use std::io::Write;
use std::path::Path;
use tauri::{AppHandle, WebviewWindow};

/// Upper bound on one exported page: a standalone document with inlined images stays far below.
const MAX_EXPORT_BYTES: usize = 32 * 1024 * 1024;

#[tauri::command(rename_all = "snake_case")]
pub fn open_data_dir(
    window: WebviewWindow,
    profile: tauri::State<'_, crate::runtime::RuntimeProfile>,
) -> Ipc<()> {
    windows::require_app_window(&window)?;
    explorer(&profile.data_dir, false).map_err(|error| error.to_string())
}

/// Reveal a document in Explorer.
///
/// An open document is revealed through its linked file. A path relative to the folder of this
/// editor is revealed without ever being opened.
#[tauri::command(rename_all = "snake_case")]
pub async fn open_document_location(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: Option<i64>,
    relative: Option<String>,
) -> Ipc<()> {
    windows::require_editor(&window)?;
    let target = window.label().to_owned();
    if let Some(relative) = relative {
        return with_library(app, move |_, _, Session { db, .. }| {
            let root = session::require(db, &target)?
                .folder
                .ok_or("Bind a workspace folder first")?;
            let path = folders::document_in_folder(&root, Path::new(&relative))?;
            explorer(&path, true)
        })
        .await;
    }
    let doc_id = doc_id.ok_or("No document was given")?;
    with_library(app, move |_, _, Session { db, tracked }| {
        let path = tracked
            .save_path(db, doc_id)?
            .ok_or("Save this scratch document first")?;
        explorer(&path, true)
    })
    .await
}

/// A file name the save dialog can show: no path separators, no control characters, `.html` last.
fn export_file_name(suggested: &str) -> String {
    let cleaned: String = suggested
        .chars()
        .filter(|ch| {
            !matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') && !ch.is_control()
        })
        .collect();
    let trimmed = cleaned.trim();
    let base = if trimmed.is_empty() {
        "quany-export"
    } else {
        trimmed
    };
    let lower = base.to_ascii_lowercase();
    if lower.ends_with(".html") || lower.ends_with(".htm") {
        base.to_owned()
    } else {
        format!("{base}.html")
    }
}

/// Write a standalone HTML page to a path the reader picks in the native save dialog.
///
/// The dialog is the only source of a path, the payload is bounded, and the bytes are swapped in
/// atomically through a temporary file, so a failed write never truncates an existing export.
#[tauri::command(rename_all = "snake_case")]
pub async fn export_html_file(
    _app: AppHandle,
    window: WebviewWindow,
    suggested_name: String,
    html: String,
) -> Ipc<Option<String>> {
    windows::require_editor(&window)?;
    if html.len() > MAX_EXPORT_BYTES {
        return Err("The exported page exceeds the 32 MiB limit".to_owned());
    }
    let name = export_file_name(&suggested_name);
    let Some(file) = rfd::AsyncFileDialog::new()
        .set_parent(&window)
        .add_filter("HTML (*.html)", &["html"])
        .set_file_name(&name)
        .save_file()
        .await
    else {
        return Ok(None);
    };
    let mut path = file.path().to_owned();
    if path.extension().is_none() {
        path.set_extension("html");
    }
    let parent = path
        .parent()
        .ok_or("The chosen path has no parent directory")?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    temp.write_all(html.as_bytes())
        .map_err(|error| error.to_string())?;
    temp.as_file()
        .sync_all()
        .map_err(|error| error.to_string())?;
    temp.persist(&path)
        .map_err(|error| error.error.to_string())?;
    Ok(Some(path.display().to_string()))
}

#[cfg(test)]
mod tests {
    use super::export_file_name;

    #[test]
    fn export_name_keeps_a_plain_name_and_adds_the_suffix() {
        assert_eq!(export_file_name("稿件"), "稿件.html");
        assert_eq!(export_file_name("report.HTML"), "report.HTML");
        assert_eq!(export_file_name("  "), "quany-export.html");
    }

    #[test]
    fn export_name_drops_path_separators() {
        assert_eq!(export_file_name("../../etc/passwd"), "....etcpasswd.html");
        assert_eq!(export_file_name("a:b*c?d"), "abcd.html");
    }
}

/// Markdown images are resolved against the folder of a document that is open in this window.
/// The path never leaves that folder, so a crafted `.md` cannot read arbitrary files.
#[tauri::command(rename_all = "snake_case")]
pub async fn read_document_asset(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
    relative_path: String,
) -> Ipc<String> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    with_library(app, move |_, _, Session { db, tracked }| {
        session::require(db, &id)?.tab_position(doc_id)?;
        let path = tracked
            .save_path(db, doc_id)?
            .ok_or("Save this scratch document first")?;
        let base_dir = path
            .parent()
            .ok_or("The document has no parent directory")?
            .to_owned();
        files::read_document_asset(&base_dir, &relative_path)
    })
    .await
}

/// Store a pasted screenshot beside a linked, writable document and return `assets/<name>`.
#[tauri::command(rename_all = "snake_case")]
pub async fn save_document_image(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
    bytes: Vec<u8>,
) -> Ipc<String> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    with_library(app, move |_, _, Session { db, tracked }| {
        session::require(db, &id)?.tab_position(doc_id)?;
        if !documents::is_document_writable(db, &id, doc_id)? {
            return Err("Cannot add images to a read-only tab".into());
        }
        let path = tracked
            .save_path(db, doc_id)?
            .ok_or("Save this scratch document first")?;
        let base_dir = path
            .parent()
            .ok_or("The document has no parent directory")?
            .to_owned();
        files::save_document_image(&base_dir, &bytes)
    })
    .await
}
