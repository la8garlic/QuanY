//! Document assets and shell reveal: Markdown images, pasted screenshots, and opening a path
//! in Explorer.
use super::explorer;
use super::Ipc;
use crate::{
    db::documents,
    events::emit::with_library,
    files,
    storage::Session,
    windows::{
        self,
        session::{self},
    },
};
use tauri::{AppHandle, WebviewWindow};

#[tauri::command(rename_all = "snake_case")]
pub fn open_data_dir(
    window: WebviewWindow,
    profile: tauri::State<'_, crate::runtime::RuntimeProfile>,
) -> Ipc<()> {
    windows::require_app_window(&window)?;
    explorer(&profile.data_dir, false).map_err(|error| error.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn open_document_location(app: AppHandle, window: WebviewWindow, doc_id: i64) -> Ipc<()> {
    windows::require_editor(&window)?;
    with_library(app, move |_, _, Session { db, tracked }| {
        let path = tracked
            .save_path(db, doc_id)?
            .ok_or("Save this scratch document first")?;
        explorer(&path, true)
    })
    .await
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
