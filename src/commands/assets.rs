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
use tauri::{AppHandle, Manager, WebviewWindow};

/// Upper bound on one exported page: a standalone document with inlined images stays far below.
const MAX_EXPORT_BYTES: usize = 32 * 1024 * 1024;

/// The data directory of this run; the scratch image sandbox lives under it.
fn data_dir(app: &AppHandle) -> std::path::PathBuf {
    app.state::<crate::runtime::RuntimeProfile>()
        .data_dir
        .clone()
}

#[tauri::command(rename_all = "snake_case")]
pub async fn open_data_dir(
    window: WebviewWindow,
    profile: tauri::State<'_, crate::runtime::RuntimeProfile>,
) -> Ipc<()> {
    windows::require_app_window(&window)?;
    let dir = profile.data_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        explorer(&dir, false).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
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

/// Windows reserved DOS device stems that cannot safely name an exported file.
fn is_reserved_device_name(name: &str) -> bool {
    let device = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    matches!(
        device.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].into_iter().any(|prefix| {
        device.strip_prefix(prefix).is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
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
    let lower = trimmed.to_ascii_lowercase();
    let (stem, has_html_ext) = if lower.ends_with(".html") {
        (&trimmed[..trimmed.len() - 5], true)
    } else if lower.ends_with(".htm") {
        (&trimmed[..trimmed.len() - 4], true)
    } else {
        (trimmed, false)
    };
    let stem_clean = stem.trim();
    if stem_clean.is_empty()
        || stem_clean.trim_matches('.').is_empty()
        || is_reserved_device_name(stem_clean)
    {
        return "quany-export.html".to_owned();
    }
    if has_html_ext {
        trimmed.to_owned()
    } else {
        format!("{trimmed}.html")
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
    let out_path = path.clone();
    tauri::async_runtime::spawn_blocking(move || -> std::result::Result<(), String> {
        let parent = out_path
            .parent()
            .ok_or_else(|| "The chosen path has no parent directory".to_owned())?;
        let mut temp =
            tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
        temp.write_all(html.as_bytes())
            .map_err(|error| error.to_string())?;
        temp.as_file()
            .sync_all()
            .map_err(|error| error.to_string())?;
        temp.persist(&out_path)
            .map_err(|error| error.error.to_string())?;
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())??;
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

    #[test]
    fn export_name_guards_empty_stems_and_reserved_device_names() {
        assert_eq!(export_file_name(".html"), "quany-export.html");
        assert_eq!(export_file_name(" .HTM "), "quany-export.html");
        assert_eq!(export_file_name("..."), "quany-export.html");
        for reserved in [
            "CON",
            "con.html",
            "NUL.htm",
            "prn",
            "aux",
            "COM1",
            "lpt9.html",
        ] {
            assert_eq!(
                export_file_name(reserved),
                "quany-export.html",
                "{reserved}"
            );
        }
    }
}

/// Markdown images are resolved against the folder of a document that is open in this window.
/// The path never leaves that folder, so a crafted `.md` cannot read arbitrary files. A scratch
/// document has no folder yet, so its images come from the per-document scratch sandbox instead.
#[tauri::command(rename_all = "snake_case")]
pub async fn read_document_asset(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
    relative_path: String,
) -> Ipc<String> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    let target = with_library(app.clone(), move |app, _, Session { db, tracked }| {
        session::require(db, &id)?.tab_position(doc_id)?;
        match tracked.save_path(db, doc_id)? {
            Some(path) => {
                let base_dir = path
                    .parent()
                    .ok_or("The document has no parent directory")?
                    .to_owned();
                Ok((base_dir, false))
            }
            None => Ok((data_dir(app), true)),
        }
    })
    .await?;
    tauri::async_runtime::spawn_blocking(move || {
        if target.1 {
            files::read_scratch_asset(&target.0, doc_id, &relative_path)
        } else {
            files::read_document_asset(&target.0, &relative_path)
        }
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

/// Store a pasted screenshot and return `assets/<name>`.
///
/// A linked document keeps its images beside its file; a scratch document keeps them in
/// `<data_dir>/scratch-assets/<doc_id>` until it is named, when they are moved next to the file.
#[tauri::command(rename_all = "snake_case")]
pub async fn save_document_image(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
    bytes: Vec<u8>,
) -> Ipc<String> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    let target = with_library(app.clone(), move |app, _, Session { db, tracked }| {
        session::require(db, &id)?.tab_position(doc_id)?;
        if !documents::is_document_writable(db, &id, doc_id)? {
            return Err("Cannot add images to a read-only tab".into());
        }
        match tracked.save_path(db, doc_id)? {
            Some(path) => {
                let base_dir = path
                    .parent()
                    .ok_or("The document has no parent directory")?
                    .to_owned();
                Ok((base_dir, false))
            }
            None => Ok((data_dir(app), true)),
        }
    })
    .await?;
    tauri::async_runtime::spawn_blocking(move || {
        if target.1 {
            files::save_scratch_image(&target.0, doc_id, &bytes)
        } else {
            files::save_document_image(&target.0, &bytes)
        }
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

/// The folder of a linked document, proven to be a real `.md` file in this window.
fn markdown_dir(
    db: &rusqlite::Connection,
    tracked: &mut crate::tracking::TrackedFiles,
    window: &str,
    doc_id: i64,
) -> crate::error::Result<std::path::PathBuf> {
    session::require(db, window)?.tab_position(doc_id)?;
    let path = tracked
        .save_path(db, doc_id)?
        .ok_or("Save this scratch document first")?;
    if !path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
    {
        return Err("Images are only cleaned for Markdown documents".into());
    }
    path.parent()
        .map(std::path::Path::to_path_buf)
        .ok_or_else(|| "The document has no parent directory".into())
}

/// Every Markdown body in `dir`, preferring the library copy over the one on disk.
///
/// The library always holds the newest text — an unsaved paragraph may already reference a
/// freshly pasted image — so a document with a row is read from there and only a `.md` no row
/// knows about falls back to the file itself.
fn markdown_body_index(
    db: &rusqlite::Connection,
    dir: &Path,
) -> crate::error::Result<Vec<(std::path::PathBuf, String)>> {
    let dir = dunce::canonicalize(dir)?;
    let mut bodies = Vec::new();
    for document in crate::storage::list_documents(db)? {
        let Some(path) = document.path else { continue };
        let path = std::path::PathBuf::from(path);
        if !path
            .parent()
            .is_some_and(|parent| folders::same_path_ci(parent, &dir))
            || path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_none_or(|ext| !ext.eq_ignore_ascii_case("md"))
        {
            continue;
        }
        bodies.push((path, crate::chunks::read_body(db, document.id)?));
    }
    Ok(bodies)
}

fn same_path_ci(left: &Path, right: &Path) -> bool {
    folders::strip_prefix_ci(left, right).is_some_and(|suffix| suffix.as_os_str().is_empty())
        && folders::strip_prefix_ci(right, left).is_some_and(|suffix| suffix.as_os_str().is_empty())
}

fn same_markdown_index(
    left: &[(std::path::PathBuf, String)],
    right: &[(std::path::PathBuf, String)],
) -> bool {
    left.len() == right.len()
        && left.iter().all(|(path, body)| {
            right.iter().any(|(other_path, other_body)| {
                same_path_ci(path, other_path) && body == other_body
            })
        })
}

fn markdown_bodies_from_index(
    dir: &Path,
    index: &[(std::path::PathBuf, String)],
) -> crate::error::Result<Vec<String>> {
    let mut bodies = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let path = entry.path();
        if !path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
        {
            continue;
        }
        let canonical = dunce::canonicalize(&path)?;
        let body = match index
            .iter()
            .find(|(indexed, _)| same_path_ci(indexed, &canonical))
        {
            Some((_, body)) => body.clone(),
            None => {
                let file = std::fs::File::open(&path)?;
                let mut bytes = Vec::new();
                use std::io::Read;
                file.take(folders::MAX_FILE_BYTES + 1)
                    .read_to_end(&mut bytes)?;
                if bytes.len() as u64 > folders::MAX_FILE_BYTES {
                    return Err(crate::error::Error::validation(
                        "The Markdown file is too large to inspect",
                    ));
                }
                crate::text::Text::read(&bytes)?.body
            }
        };
        bodies.push(body);
    }
    Ok(bodies)
}

/// Image files in `<document folder>/assets` that no Markdown document in that folder mentions.
#[tauri::command(rename_all = "snake_case")]
pub async fn list_unused_assets(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
) -> Ipc<Vec<String>> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    let (dir, index) = with_library(app.clone(), move |_, _, Session { db, tracked }| {
        let dir = markdown_dir(db, tracked, &id, doc_id)?;
        Ok((dir.clone(), markdown_body_index(db, &dir)?))
    })
    .await?;
    tauri::async_runtime::spawn_blocking(move || {
        let bodies = markdown_bodies_from_index(&dir, &index)?;
        files::unused_assets(&dir, &bodies)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

/// Delete the given unused images; every name is a bare file name, checked before any unlink.
#[tauri::command(rename_all = "snake_case")]
pub async fn delete_unused_assets(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: i64,
    names: Vec<String>,
) -> Ipc<usize> {
    windows::require_editor(&window)?;
    let id = window.label().to_owned();
    let validation_id = id.clone();
    let validation_names = names.clone();
    let (dir, index) = with_library(app.clone(), move |_, _, Session { db, tracked }| {
        let dir = markdown_dir(db, tracked, &validation_id, doc_id)?;
        if !documents::is_document_writable(db, &validation_id, doc_id)? {
            return Err("Cannot delete images from a read-only tab".into());
        }
        for name in &validation_names {
            if !files::is_asset_file_name(name) {
                return Err("Invalid image file name".into());
            }
        }
        Ok((dir.clone(), markdown_body_index(db, &dir)?))
    })
    .await?;
    let scan_dir = dir.clone();
    let scan_index = index.clone();
    let approved: Vec<String> = tauri::async_runtime::spawn_blocking(move || {
        let unused: std::collections::HashSet<String> = files::unused_assets(
            &scan_dir,
            &markdown_bodies_from_index(&scan_dir, &scan_index)?,
        )?
        .into_iter()
        .collect();
        Ok::<_, crate::error::Error>(
            names
                .into_iter()
                .filter(|name| unused.contains(name))
                .collect(),
        )
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())?;
    with_library(app, move |_, _, Session { db, tracked }| {
        let current_dir = markdown_dir(db, tracked, &id, doc_id)?;
        if !same_path_ci(&current_dir, &dir) {
            return Err("The document folder changed while checking unused images".into());
        }
        if !documents::is_document_writable(db, &id, doc_id)? {
            return Err("Cannot delete images from a read-only tab".into());
        }
        let current_index = markdown_body_index(db, &current_dir)?;
        if !same_markdown_index(&index, &current_index) {
            return Err("Markdown documents changed while checking unused images".into());
        }
        files::delete_assets(&current_dir, &approved)
    })
    .await
}

#[cfg(test)]
mod asset_cleanup_tests {
    use super::*;
    use crate::storage::{Library, Session};

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";

    /// An image referenced only from the *library* copy of another chapter is still in use, so a
    /// neighbour's unsaved paragraph must never turn a live screenshot into an orphan.
    #[test]
    fn unused_images_respect_every_markdown_body_in_the_folder() -> crate::error::Result<()> {
        let root = tempfile::tempdir()?;
        let library = Library::open(root.path(), root.path())?;
        let chapter = root.path().join("ch01.md");
        let neighbour = root.path().join("ch02.md");
        std::fs::write(&chapter, "# 一\n\n![](assets/live.png)\n")?;
        std::fs::write(&neighbour, "# 二\n")?;
        std::fs::create_dir(root.path().join("assets"))?;
        for name in ["live.png", "unused.png", "db-only.png"] {
            std::fs::write(root.path().join("assets").join(name), PNG)?;
        }

        library.access(|Session { db, tracked }| {
            let first = files::open_disk_file(db, tracked, &chapter)?.id;
            let second = files::open_disk_file(db, tracked, &neighbour)?.id;
            // An unsaved paragraph in the *other* chapter references one more image.
            crate::storage::replace_content(db, second, "# 二\n\n![](assets/db-only.png)")?;

            // A window with no session row in this test simply has no document to clean.
            assert!(markdown_dir(db, tracked, "editor-1", first).is_err());

            let index = markdown_body_index(db, root.path())?;
            let bodies = markdown_bodies_from_index(root.path(), &index)?;
            assert_eq!(bodies.len(), 2);
            assert_eq!(
                files::unused_assets(root.path(), &bodies)?,
                vec!["unused.png".to_owned()]
            );
            Ok(())
        })
    }

    #[test]
    fn delete_refuses_any_name_that_is_not_a_bare_image_file() -> crate::error::Result<()> {
        let root = tempfile::tempdir()?;
        std::fs::create_dir(root.path().join("assets"))?;
        std::fs::write(root.path().join("assets").join("orphan.png"), PNG)?;
        for bad in ["../orphan.png", "assets/orphan.png", "orphan.exe", ".."] {
            assert!(
                files::delete_assets(root.path(), &[bad.to_owned()]).is_err(),
                "{bad:?}"
            );
        }
        assert_eq!(
            files::delete_assets(root.path(), &["orphan.png".to_owned()])?,
            1
        );
        assert!(!root.path().join("assets").join("orphan.png").exists());
        Ok(())
    }
}
