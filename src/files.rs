use crate::{
    archive, chunks,
    db::documents,
    error::{Error, Result},
    format,
    language::tr,
    storage,
    text::{Encoding, Text},
    tracking::{self, TrackedFiles},
};
use rusqlite::Connection;

/// The external-change holds live in the document repository; re-exported here because the save
/// path and the disk watcher describe them from this module.
pub use crate::db::documents::has_external_hold;
/// Taking a hold is only exercised from the tests in this module.
#[cfg(test)]
pub use crate::db::documents::hold_external;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Component, Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};
use tempfile::NamedTempFile;

const MAX_DOCUMENT_BYTES: u64 = 20 * 1024 * 1024;

pub struct OpenedFile {
    pub id: i64,
    pub reloaded_version: Option<u64>,
}

pub fn open_disk_file(
    db: &mut Connection,
    tracked: &mut TrackedFiles,
    path: &Path,
) -> Result<OpenedFile> {
    format::ensure_supported_extension(path)?;
    let path = dunce::canonicalize(path)?;
    let mut file = File::open(&path)?;
    let raw = read_bounded(&mut file)?;
    let existing = documents::find_linked(db, &path)?;
    let tx = db.transaction()?;
    let (id, reloaded_version) = match existing {
        Some(documents::LinkedDocument {
            id,
            pending: false,
            baseline,
        }) if baseline != raw => (id, Some(reload(&tx, id, &raw, false)?)),
        Some(linked) => (linked.id, None),
        None => {
            let decoded = Text::read(&raw)?;
            (
                documents::insert_linked(&tx, &path, &raw, decoded.encoding, &decoded.body)?,
                None,
            )
        }
    };
    tx.commit()?;
    // Keep the existing identity for pending edits if another file occupies the old path.
    if !documents::is_pending(db, id)? {
        tracked.track_file(id, &path, file)?;
    } else {
        tracked.track(db, id)?;
    }
    Ok(OpenedFile {
        id,
        reloaded_version,
    })
}

fn parent(path: &Path) -> Result<&Path> {
    path.parent()
        .ok_or_else(|| tr("文件缺少上级目录。", "The file has no parent directory.").into())
}

fn stage(path: &Path, bytes: &[u8]) -> Result<NamedTempFile> {
    let mut temp = NamedTempFile::new_in(parent(path)?)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    Ok(temp)
}

fn bind(
    db: &mut Connection,
    id: i64,
    path: &Path,
    bytes: &[u8],
    body: &str,
    encoding: Encoding,
) -> Result<()> {
    let tx = db.transaction()?;
    chunks::replace_body(&tx, id, body)?;
    documents::rebind(&tx, id, path, bytes, encoding)?;
    tx.commit()?;
    Ok(())
}

fn same_path(first: &Path, second: &Path) -> bool {
    crate::folders::same_path_ci(first, second)
}

fn canonical_destination(path: &Path) -> Result<PathBuf> {
    format::ensure_supported_extension(path)?;
    let name = path
        .file_name()
        .expect("supported path has a filename")
        .to_str()
        .ok_or("Filename is not Unicode")?;
    let validated = format::validate_filename(name, format::default_extension())?;
    Ok(dunce::canonicalize(parent(path)?)?.join(validated))
}

pub fn publish(
    db: &mut Connection,
    tracked: &mut TrackedFiles,
    id: i64,
    destination: Option<&Path>,
) -> Result<storage::DocumentSummary> {
    write_document(db, tracked, id, destination, false, false)
}

pub fn convert_to_utf8(
    db: &mut Connection,
    tracked: &mut TrackedFiles,
    id: i64,
) -> Result<storage::DocumentSummary> {
    write_document(db, tracked, id, None, true, false)
}

fn write_document(
    db: &mut Connection,
    tracked: &mut TrackedFiles,
    id: i64,
    destination: Option<&Path>,
    convert: bool,
    overwrite: bool,
) -> Result<storage::DocumentSummary> {
    let destination = destination.map(canonical_destination).transpose()?;
    let resolved = tracked.resolve(db, id)?;
    let summary = storage::document_summary(db, id)?;
    let linked = resolved.or_else(|| summary.path.as_ref().map(PathBuf::from));
    let chosen = destination.as_deref().or(linked.as_deref()).ok_or(tr(
        "请先为临时草稿选择保存路径。",
        "Choose a save location for this scratch document first.",
    ))?;
    let same_link = summary
        .path
        .as_deref()
        .is_some_and(|path| same_path(Path::new(path), chosen));
    let target = if same_link {
        linked.as_deref().ok_or(tr(
            "原文件已移动或删除，请另存为。",
            "The original file moved or was deleted. Use Save as.",
        ))?
    } else {
        chosen
    };
    let replace_existing = same_link && (destination.is_none() || target.try_exists()?);
    documents::owner_of_path(db, target, Some(id))?;
    let base = documents::baseline(db, id)?;
    let body = chunks::read_body(db, id)?;
    if body.contains('\0') {
        return Err(tr(
            "正文含空字符，无法保存为纯文本。",
            "Plain text cannot contain null characters.",
        )
        .into());
    }
    let (bytes, encoding): (Cow<'_, [u8]>, Encoding) = match base.as_deref() {
        Some(base)
            if summary.encoding.is_utf8()
                && !base.contains(&b'\r')
                && std::str::from_utf8(base).is_ok() =>
        {
            (Cow::Borrowed(body.as_bytes()), Encoding::Utf8)
        }
        Some(base) => {
            let text = if summary.encoding.is_utf8() && std::str::from_utf8(base).is_ok() {
                Text::read_utf8(base)?
            } else {
                Text::read(base)?
            };
            if convert {
                (Cow::Owned(text.encode_utf8(&body)), Encoding::Utf8)
            } else if text.body == body {
                (Cow::Borrowed(base), text.encoding)
            } else {
                (Cow::Owned(text.encode(&body)?), text.encoding)
            }
        }
        None => (Cow::Borrowed(body.as_bytes()), Encoding::Utf8),
    };

    if replace_existing {
        if !overwrite && has_external_hold(db, id)? {
            return Err(Error::external_change(target, false));
        }
        let baseline = base.as_deref().expect("linked document has a baseline");
        let temp = stage(target, &bytes)?;
        // Allow replacement by this process while preventing in-place writes during validation.
        let mut original = match open_for_read(target) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(Error::external_change(target, true));
            }
            result => result?,
        };
        let disk = read_bounded(&mut original)?;
        if tracked
            .resolve(db, id)?
            .as_deref()
            .is_some_and(|path| !same_path(path, target))
        {
            return Err(io::Error::from(io::ErrorKind::Interrupted).into());
        }
        if !overwrite && disk != baseline && disk != bytes.as_ref() {
            return Err(Error::external_change(target, false));
        }
        if overwrite {
            let tx = db.transaction()?;
            archive::checkpoint(&tx, id, true)?;
            if let Ok(text) = Text::read(&disk) {
                archive::save_body(&tx, id, &text.body)?;
            }
            tx.commit()?;
        }
        if disk == bytes.as_ref() {
            bind(db, id, target, &bytes, &body, encoding)?;
            tracked.track_file(id, target, original)?;
        } else {
            let staged_path = temp.into_temp_path();
            let new_identity = tracking::metadata_handle(&staged_path)?;
            let backup_dir = tempfile::tempdir_in(parent(target)?)?;
            let backup = backup_dir.path().join("original");
            let replacement = winsafe::ReplaceFile(
                &target.to_string_lossy(),
                &staged_path.to_string_lossy(),
                Some(&backup.to_string_lossy()),
                winsafe::co::REPLACEFILE::IGNORE_MERGE_ERRORS
                    | winsafe::co::REPLACEFILE::IGNORE_ACL_ERRORS,
            );
            drop(original);
            if let Err(error) = replacement {
                drop(new_identity);
                if backup.try_exists()? {
                    return Err(rollback_replacement(
                        error.into(),
                        target,
                        &backup,
                        backup_dir,
                    ));
                }
                return Err(error.into());
            }
            let commit = (|| -> Result<()> {
                if fs::read(&backup)? != disk {
                    return Err(Error::external_change(target, false));
                }
                bind(db, id, target, &bytes, &body, encoding)
            })();
            if let Err(error) = commit {
                drop(new_identity);
                return Err(rollback_replacement(error, target, &backup, backup_dir));
            }
            tracked.track_file(id, target, new_identity)?;
        }
    } else {
        let file = stage(target, &bytes)?
            .persist_noclobber(target)
            .map_err(|error| error.error)?;
        if let Err(error) = bind(db, id, target, &bytes, &body, encoding) {
            drop(file);
            rollback(error, fs::remove_file(target))?;
        } else {
            tracked.track_file(id, target, file)?;
        }
    }
    Ok(storage::document_summary(db, id)?)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ExternalConflict {
    pub doc_id: i64,
    pub path: PathBuf,
    pub disk_modified: Option<u64>,
    pub missing: bool,
    #[serde(skip)]
    fingerprint: Option<[u8; 32]>,
}

impl ExternalConflict {
    pub fn changed(doc_id: i64, path: PathBuf) -> Self {
        Self {
            doc_id,
            path,
            disk_modified: None,
            missing: false,
            fingerprint: None,
        }
    }

    /// Record whether the linked file is *gone* rather than merely changed, which is what the
    /// frontend asks before offering "keep mine" versus "the file no longer exists".
    pub fn with_missing(mut self, missing: bool) -> Self {
        self.missing = missing;
        self
    }
}

pub enum DiskCheck {
    Unchanged,
    Reloaded(u64),
    Conflict(ExternalConflict),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskStamp {
    pub len: u64,
    pub modified: Option<std::time::SystemTime>,
}

pub fn disk_stamp(path: &Path) -> io::Result<DiskStamp> {
    let meta = fs::metadata(path)?;
    Ok(DiskStamp {
        len: meta.len(),
        modified: meta.modified().ok(),
    })
}

fn open_for_read(path: &Path) -> io::Result<File> {
    File::options().read(true).share_mode(1 | 4).open(path)
}

fn read_bounded(reader: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_DOCUMENT_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_DOCUMENT_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "The document exceeds the 20 MiB size limit",
        ));
    }
    Ok(bytes)
}

fn read_disk(path: &Path) -> io::Result<(File, Vec<u8>)> {
    let read = || -> io::Result<(File, Vec<u8>)> {
        let mut file = open_for_read(path)?;
        if file.metadata()?.len() > MAX_DOCUMENT_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "The document exceeds the 20 MiB size limit",
            ));
        }
        let bytes = read_bounded(&mut file)?;
        Ok((file, bytes))
    };
    match read() {
        Err(error) if matches!(error.raw_os_error(), Some(32 | 33)) => {
            std::thread::sleep(Duration::from_millis(50));
            read()
        }
        result => result,
    }
}

fn reload(db: &Connection, id: i64, bytes: &[u8], force_checkpoint: bool) -> Result<u64> {
    let text = Text::read(bytes)?;
    archive::checkpoint(db, id, force_checkpoint)?;
    if !force_checkpoint {
        // Autosave checkpoints are throttled. Preserve the exact prior body on disk reloads.
        let previous = chunks::read_body(db, id)?;
        archive::save_body(db, id, &previous)?;
    }
    chunks::replace_body(db, id, &text.body)?;
    documents::reset_after_reload(db, id, bytes, text.encoding)?;
    Ok(storage::advance_version(db, id, !force_checkpoint)?)
}

pub fn check_disk(
    db: &mut Connection,
    tracked: &mut TrackedFiles,
    id: i64,
    force: bool,
) -> Result<DiskCheck> {
    let resolved = tracked.resolve(db, id)?;
    let needs_identity = resolved.is_none();
    let summary = storage::document_summary(db, id)?;
    let path = resolved
        .or_else(|| summary.path.map(PathBuf::from))
        .ok_or("Document has no disk path")?;
    let (file, bytes) = match read_disk(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound && !force => {
            return Ok(DiskCheck::Conflict(ExternalConflict {
                missing: true,
                ..ExternalConflict::changed(id, path)
            }));
        }
        result => result?,
    };
    let baseline = documents::baseline(db, id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    if !force && bytes == baseline {
        if needs_identity {
            tracked.track_file(id, &path, file)?;
        }
        return Ok(DiskCheck::Unchanged);
    }
    if !force && (summary.pending || Text::read(&bytes).is_err()) {
        let disk_modified = file
            .metadata()?
            .modified()?
            .duration_since(UNIX_EPOCH)
            .ok()
            .map(|duration| duration.as_secs());
        return Ok(DiskCheck::Conflict(ExternalConflict {
            doc_id: id,
            path,
            disk_modified,
            missing: false,
            fingerprint: Some(Sha256::digest(&bytes).into()),
        }));
    }
    let tx = db.transaction()?;
    let version = reload(&tx, id, &bytes, force)?;
    tx.commit()?;
    tracked.track_file(id, &path, file)?;
    Ok(DiskCheck::Reloaded(version))
}

pub fn overwrite_disk(
    db: &mut Connection,
    tracked: &mut TrackedFiles,
    id: i64,
) -> Result<storage::DocumentSummary> {
    write_document(db, tracked, id, None, false, true)
}

fn rollback_replacement(
    error: Error,
    target: &Path,
    backup: &Path,
    backup_dir: tempfile::TempDir,
) -> Error {
    if let Err(restore) = fs::rename(backup, target) {
        let backup_dir = backup_dir.keep();
        return format!(
            "{error} · Rollback failed: {restore} · Original kept in {}",
            backup_dir.display()
        )
        .into();
    }
    error
}

fn rollback<E: std::fmt::Display>(
    error: Error,
    recovery: std::result::Result<(), E>,
) -> Result<()> {
    match recovery {
        Ok(()) => Err(error),
        Err(rollback) => Err(format!("{error} · Rollback failed: {rollback}").into()),
    }
}

pub fn create_empty(path: &Path) -> Result<()> {
    let path = canonical_destination(path)?;
    match File::options().write(true).create_new(true).open(path) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub fn create_file_in_folder(
    db: &mut Connection,
    tracked: &mut TrackedFiles,
    dir: &Path,
    name: &str,
) -> Result<i64> {
    let target = dunce::canonicalize(dir)?.join(format::validate_filename(
        name,
        format::default_extension(),
    )?);
    documents::owner_of_path(db, &target, None)?;
    let tx = db.transaction()?;
    let id = documents::insert_empty_linked(&tx, &target)?;
    let file = stage(&target, &[])?
        .persist_noclobber(&target)
        .map_err(|error| error.error)?;
    if let Err(error) = tx.commit() {
        drop(file);
        rollback(error.into(), fs::remove_file(&target))?;
    } else {
        tracked.track_file(id, &target, file)?;
    }
    Ok(id)
}

pub fn rename_linked(
    db: &mut Connection,
    tracked: &mut TrackedFiles,
    id: i64,
    new_name: &str,
) -> Result<storage::DocumentSummary> {
    let source = tracked
        .save_path(db, id)?
        .ok_or(tr("请先保存草稿。", "Save this scratch document first."))?;
    let fallback = format::from_path(&source)
        .map(format::DocumentFormat::extension)
        .unwrap_or_else(format::default_extension);
    let new_name = format::validate_filename(new_name, fallback)?;
    let target = parent(&source)?.join(new_name);
    if source == target {
        return Ok(storage::document_summary(db, id)?);
    }
    documents::owner_of_path(db, &target, Some(id))?;
    let tx = db.transaction()?;
    documents::relink_path(&tx, id, &target)?;
    // MoveFileW refuses to overwrite a different destination and handles in-place case changes.
    winsafe::MoveFile(&source.to_string_lossy(), &target.to_string_lossy())?;
    if let Err(error) = tx.commit() {
        rollback(
            error.into(),
            winsafe::MoveFile(&target.to_string_lossy(), &source.to_string_lossy()),
        )?;
    }
    tracked.track_file(id, &target, tracking::metadata_handle(&target)?)?;
    Ok(storage::document_summary(db, id)?)
}

fn restore_parked_file(
    parked: &Path,
    path: &Path,
    restore_attrs: Option<winsafe::co::FILE_ATTRIBUTE>,
    temporary: tempfile::TempDir,
    error: Error,
) -> Result<()> {
    if let Some(attrs) = restore_attrs {
        let _ = winsafe::SetFileAttributes(&parked.to_string_lossy(), attrs);
    }
    let restore = winsafe::MoveFile(&parked.to_string_lossy(), &path.to_string_lossy());
    if restore.is_err() {
        // Preserve the only copy if Windows rejects the rollback.
        let _ = temporary.keep();
    }
    rollback(error, restore)
}

pub fn delete_document_permanently(
    db: &mut Connection,
    tracked: &mut TrackedFiles,
    id: i64,
    expected_path: &Path,
) -> Result<()> {
    let path = tracked
        .save_path(db, id)?
        .ok_or("Only a linked file can be permanently deleted here")?;
    if !same_path(&path, expected_path) {
        return Err(tr(
            "文件路径已变化，请重新核对后再删除。",
            "The file path changed. Confirm its current location before deleting.",
        )
        .into());
    }
    let tx = db.transaction()?;
    // The cascading delete drops every viewport of this document, so each window that was
    // showing one falls back to a sibling tab before the rows disappear.
    documents::delete_with_viewports(&tx, id)?;
    {
        let temporary = tempfile::tempdir_in(parent(&path)?)?;
        let parked = temporary.path().join("deleting");
        winsafe::MoveFile(&path.to_string_lossy(), &parked.to_string_lossy())?;
        let attrs = match winsafe::GetFileAttributes(&parked.to_string_lossy()) {
            Ok(attrs) => attrs,
            Err(error) => {
                return restore_parked_file(&parked, &path, None, temporary, error.into());
            }
        };
        let restore_attrs = if attrs.has(winsafe::co::FILE_ATTRIBUTE::READONLY) {
            let writable = attrs & !winsafe::co::FILE_ATTRIBUTE::READONLY;
            if let Err(error) = winsafe::SetFileAttributes(&parked.to_string_lossy(), writable) {
                return restore_parked_file(&parked, &path, None, temporary, error.into());
            }
            Some(attrs)
        } else {
            None
        };
        if let Err(error) = tx.commit() {
            return restore_parked_file(&parked, &path, restore_attrs, temporary, error.into());
        }
        if let Err(error) = fs::remove_file(&parked) {
            let preserved = temporary.keep();
            return Err(format!(
                "The document was removed from the library, but its parked file remains at {}: {error}",
                preserved.display()
            )
            .into());
        }
        let _ = temporary.close();
    }
    tracked.untrack(id);
    Ok(())
}

/// The result of a workspace file operation: where the item now lives, relative to the bound
/// folder, and which documents had their stored path rewritten.
pub struct WorkspaceChange {
    pub relative: PathBuf,
    pub documents: Vec<i64>,
}

fn relative_to(root: &Path, path: &Path) -> Result<PathBuf> {
    let root = dunce::canonicalize(root)?;
    let path = dunce::canonicalize(path)?;
    crate::folders::strip_prefix_ci(&path, &root).ok_or_else(|| {
        tr(
            "路径不在工作区内。",
            "The path is outside the workspace folder.",
        )
        .into()
    })
}

/// Validate an uncanonicalized workspace-relative path: reject tooling directories (`.git`,
/// `node_modules`, `target`) and refuse any symlink or junction component before canonicalization
/// can resolve it to a real target.
fn ensure_workspace_relative_safe(root: &Path, relative: &Path) -> Result<()> {
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err("Expected a relative path inside the workspace folder".into());
    }
    let mut cursor = dunce::canonicalize(root)?;
    for component in relative.components() {
        let Component::Normal(name) = component else {
            continue;
        };
        if crate::folders::is_ignored_directory_name(name) {
            return Err(tr(
                "受保护的工具目录不能在此操作。",
                "Protected tooling directories cannot be modified here.",
            )
            .into());
        }
        cursor.push(name);
        if let Ok(metadata) = fs::symlink_metadata(&cursor) {
            if crate::folders::is_disallowed_reparse_point_with_meta(&cursor, &metadata)? {
                return Err(tr(
                    "符号链接和目录联接不能在此操作。",
                    "Symlinks and junctions cannot be modified here.",
                )
                .into());
            }
        }
    }
    Ok(())
}

/// Every linked document stored below `dir`, with the path it currently holds.
fn documents_within(db: &Connection, dir: &Path) -> Result<Vec<(i64, PathBuf)>> {
    let mut found = Vec::new();
    for document in documents::list_documents(db)? {
        let Some(path) = document.path else {
            continue;
        };
        let path = PathBuf::from(path);
        if crate::folders::is_within(&path, dir) {
            found.push((document.id, path));
        }
    }
    Ok(found)
}

fn no_op(relative: &Path) -> WorkspaceChange {
    WorkspaceChange {
        relative: relative.to_owned(),
        documents: Vec::new(),
    }
}

/// Create a directory inside the bound workspace. The name is validated with the same Windows
/// component rules a file name gets, so a reserved device name can never be created.
pub fn create_directory_in_folder(
    root: &Path,
    parent: Option<&Path>,
    name: &str,
) -> Result<PathBuf> {
    let root = dunce::canonicalize(root)?;
    let base = match parent {
        Some(parent) => dunce::canonicalize(parent)?,
        None => root.clone(),
    };
    if base != root && !crate::folders::is_within(&base, &root) {
        return Err(tr("目录不在工作区内。", "The folder is outside the workspace.").into());
    }
    let target = base.join(format::validate_directory_name(name)?);
    if target.try_exists()? {
        return Err(tr("同名目录已存在。", "That folder already exists.").into());
    }
    fs::create_dir(&target)?;
    Ok(target)
}

/// Rename a file or a whole subtree, keeping the SQLite path of every document below it in sync
/// inside the same transaction as the move.
pub fn rename_workspace_path(
    db: &mut Connection,
    tracked: &mut TrackedFiles,
    root: &Path,
    relative: &Path,
    new_name: &str,
) -> Result<WorkspaceChange> {
    ensure_workspace_relative_safe(root, relative)?;
    let source = crate::folders::path_in_folder(root, relative)?;
    if source == dunce::canonicalize(root)? {
        return Err(tr(
            "不能重命名工作区根目录。",
            "The workspace root cannot be renamed.",
        )
        .into());
    }
    let target = if source.is_dir() {
        if crate::folders::is_ignored_directory_name(OsStr::new(new_name)) {
            return Err(tr(
                "受保护的工具目录不能在此操作。",
                "Protected tooling directories cannot be modified here.",
            )
            .into());
        }
        parent(&source)?.join(format::validate_directory_name(new_name)?)
    } else {
        format::ensure_supported_extension(&source)?;
        let extension = source
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or(format::default_extension());
        parent(&source)?.join(format::validate_filename(new_name, extension)?)
    };
    if source == target {
        return Ok(no_op(relative));
    }
    if !same_path(&source, &target) && target.try_exists()? {
        return Err(tr("目标名称已存在。", "That name already exists.").into());
    }
    relocate(db, tracked, root, &source, &target)
}

/// Move a file or a subtree into another directory of the same workspace (`None` is the root).
pub fn move_workspace_path(
    db: &mut Connection,
    tracked: &mut TrackedFiles,
    root: &Path,
    relative: &Path,
    target_dir: Option<&Path>,
) -> Result<WorkspaceChange> {
    ensure_workspace_relative_safe(root, relative)?;
    let source = crate::folders::path_in_folder(root, relative)?;
    let root = dunce::canonicalize(root)?;
    if source == root {
        return Err(tr(
            "不能移动工作区根目录。",
            "The workspace root cannot be moved.",
        )
        .into());
    }
    if !source.is_dir() {
        format::ensure_supported_extension(&source)?;
    }
    let destination = match target_dir {
        Some(directory) => {
            ensure_workspace_relative_safe(&root, directory)?;
            crate::folders::directory_in_folder(&root, directory)?
        }
        None => root.clone(),
    };
    if source.is_dir()
        && (same_path(&destination, &source) || crate::folders::is_within(&destination, &source))
    {
        return Err(tr(
            "不能把目录移动到它自己内部。",
            "A folder cannot be moved inside itself.",
        )
        .into());
    }
    if same_path(&destination, parent(&source)?) {
        return Ok(no_op(relative));
    }
    let name = source
        .file_name()
        .ok_or_else(|| tr("路径缺少名称。", "The path has no name.").to_owned())?;
    let target = destination.join(name);
    if target.try_exists()? {
        return Err(tr(
            "目标目录中已有同名项目。",
            "The target folder already holds that name.",
        )
        .into());
    }
    relocate(db, tracked, root.as_path(), &source, &target)
}

/// Delete one file or one empty directory. An open document goes through the full permanent
/// delete so its viewports, history and snapshots disappear with it; the id of the document that
/// was removed is handed back so the caller can still close its tabs and refresh its windows.
pub fn delete_workspace_path(
    db: &mut Connection,
    tracked: &mut TrackedFiles,
    root: &Path,
    relative: &Path,
    expected: &Path,
) -> Result<Option<i64>> {
    ensure_workspace_relative_safe(root, relative)?;
    let path = crate::folders::path_in_folder(root, relative)?;
    if path == dunce::canonicalize(root)? {
        return Err(tr(
            "不能删除工作区根目录。",
            "The workspace root cannot be deleted.",
        )
        .into());
    }
    let expected = dunce::canonicalize(expected)?;
    if !same_path(&path, &expected) {
        return Err(tr(
            "文件路径已变化，请重新核对后再删除。",
            "The file path changed. Confirm its current location before deleting.",
        )
        .into());
    }
    if path.is_dir() {
        if fs::read_dir(&path)?.next().is_some() {
            return Err(tr(
                "目录非空，已取消删除以防误删。",
                "The folder is not empty; deleting it was cancelled.",
            )
            .into());
        }
        fs::remove_dir(&path)?;
        return Ok(None);
    }
    format::ensure_supported_extension(&path)?;
    match documents::find_id_by_path(db, &path)? {
        Some(id) => {
            delete_document_permanently(db, tracked, id, &path)?;
            Ok(Some(id))
        }
        None => {
            fs::remove_file(&path)?;
            Ok(None)
        }
    }
}

/// Move `source` to `target` and rewrite every stored path below it in the same transaction.
fn relocate(
    db: &mut Connection,
    tracked: &mut TrackedFiles,
    root: &Path,
    source: &Path,
    target: &Path,
) -> Result<WorkspaceChange> {
    if source.is_dir() {
        let mut plans = Vec::new();
        for (id, path) in documents_within(db, source)? {
            let suffix = crate::folders::strip_prefix_ci(&path, source).ok_or_else(|| {
                tr(
                    "路径不在工作区内。",
                    "The path is outside the workspace folder.",
                )
                .to_owned()
            })?;
            let moved = target.join(suffix);
            documents::owner_of_path(db, &moved, Some(id))?;
            plans.push((id, moved));
        }
        let tx = db.transaction()?;
        for (id, path) in &plans {
            documents::relink_path(&tx, *id, path)?;
        }
        fs::rename(source, target)?;
        if let Err(error) = tx.commit() {
            rollback(error.into(), fs::rename(target, source))?;
        }
        let mut documents = Vec::with_capacity(plans.len());
        for (id, _) in &plans {
            tracked.untrack(*id);
            tracked.track(db, *id)?;
            documents.push(*id);
        }
        return Ok(WorkspaceChange {
            relative: relative_to(root, target)?,
            documents,
        });
    }
    let id = documents::find_id_by_path(db, source)?;
    documents::owner_of_path(db, target, id)?;
    let tx = db.transaction()?;
    if let Some(id) = id {
        documents::relink_path(&tx, id, target)?;
    }
    winsafe::MoveFile(&source.to_string_lossy(), &target.to_string_lossy())?;
    if let Err(error) = tx.commit() {
        rollback(
            error.into(),
            winsafe::MoveFile(&target.to_string_lossy(), &source.to_string_lossy()),
        )?;
    }
    let mut documents = Vec::new();
    if let Some(id) = id {
        tracked.untrack(id);
        tracked.track(db, id)?;
        documents.push(id);
    }
    Ok(WorkspaceChange {
        relative: relative_to(root, target)?,
        documents,
    })
}

/// Markdown image assets are limited to a whitelist and a hard size ceiling. Anything that
/// could execute is refused, and SVG is only ever handed out as an inert `image/svg+xml`
/// data URL, which the WebView renders inside `<img>` where scripts cannot run.
const ASSET_LIMIT: u64 = 10 * 1024 * 1024;

fn asset_mime(extension: &str) -> Option<&'static str> {
    Some(match extension.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        _ => return None,
    })
}

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let triple = (u32::from(chunk[0]) << 16)
            | (u32::from(chunk.get(1).copied().unwrap_or(0)) << 8)
            | u32::from(chunk.get(2).copied().unwrap_or(0));
        out.push(TABLE[(triple >> 18) as usize & 63] as char);
        out.push(TABLE[(triple >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(triple >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[triple as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Resolve a document-relative asset path. Rejects drive letters, absolute paths, UNC prefixes
/// and any `..` segment before the path ever touches the filesystem, then re-checks the
/// canonical result so symlinks cannot escape the document folder either.
pub fn resolve_asset_path(base_dir: &Path, relative: &str) -> Result<PathBuf> {
    let candidate = Path::new(relative);
    if relative.is_empty() || candidate.is_absolute() {
        return Err(tr("图片路径无效。", "Invalid image path.").into());
    }
    if candidate
        .components()
        .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(tr("图片路径无效。", "Invalid image path.").into());
    }
    let extension = candidate
        .extension()
        .and_then(|extension| extension.to_str())
        .ok_or(tr("图片路径无效。", "Invalid image path."))?;
    if asset_mime(extension).is_none() {
        return Err(tr("不支持的图片格式。", "Unsupported image format.").into());
    }
    let base = dunce::canonicalize(base_dir)?;
    let resolved = dunce::canonicalize(base.join(candidate))?;
    if !crate::folders::is_within(&resolved, &base) {
        return Err(tr("图片路径无效。", "Invalid image path.").into());
    }
    Ok(resolved)
}

pub fn read_document_asset(base_dir: &Path, relative: &str) -> Result<String> {
    let path = resolve_asset_path(base_dir, relative)?;
    let metadata = fs::metadata(&path)?;
    if !metadata.is_file() {
        return Err(tr("图片不存在。", "The image does not exist.").into());
    }
    if metadata.len() > ASSET_LIMIT {
        return Err(tr(
            "图片超过 10 MiB 上限。",
            "The image exceeds the 10 MiB limit.",
        )
        .into());
    }
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .ok_or(tr("图片路径无效。", "Invalid image path."))?;
    let mime =
        asset_mime(extension).ok_or(tr("不支持的图片格式。", "Unsupported image format."))?;
    let mut bytes = Vec::new();
    // Bound the read itself: the file may grow between the metadata check above and this open,
    // and an unbounded `read_to_end` would then pull the whole thing into memory.
    File::options()
        .read(true)
        .share_mode(1 | 4)
        .open(&path)?
        .take(ASSET_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > ASSET_LIMIT {
        return Err(tr(
            "图片超过 10 MiB 上限。",
            "The image exceeds the 10 MiB limit.",
        )
        .into());
    }
    Ok(format!("data:{mime};base64,{}", base64(&bytes)))
}

fn sniff_image(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("jpg")
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// Store a pasted screenshot next to the document and return its `assets/<name>` reference.
pub fn save_document_image(base_dir: &Path, bytes: &[u8]) -> Result<String> {
    if bytes.is_empty() || bytes.len() as u64 > ASSET_LIMIT {
        return Err(tr(
            "图片超过 10 MiB 上限。",
            "The image exceeds the 10 MiB limit.",
        )
        .into());
    }
    let extension = sniff_image(bytes).ok_or(tr(
        "仅支持粘贴 PNG、JPEG 或 WebP 图片。",
        "Only PNG, JPEG or WebP images can be pasted.",
    ))?;
    let base = dunce::canonicalize(base_dir)?;
    let directory = base.join("assets");
    // An `assets` junction or symlink planted in the document folder would silently redirect
    // every pasted image outside it, while cloud placeholders (OneDrive) must still work.
    if let Ok(metadata) = fs::symlink_metadata(&directory) {
        if crate::folders::is_disallowed_reparse_point_with_meta(&directory, &metadata)? {
            return Err(tr(
                "图片目录是链接，已拒绝写入。",
                "The image folder is a link; writing into it was refused.",
            )
            .into());
        }
    }
    fs::create_dir_all(&directory)?;
    let canonical_dir = dunce::canonicalize(&directory)?;
    if !crate::folders::is_within(&canonical_dir, &base) {
        return Err(tr(
            "图片目录不在文档所在文件夹内。",
            "The image folder is outside the document's folder.",
        )
        .into());
    }
    let mut random = [0u8; 4];
    getrandom::fill(&mut random).map_err(|error| io::Error::other(error.to_string()))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or_default();
    let short: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    let name = format!("img-{stamp}-{short}.{extension}");
    // create_new refuses to overwrite an existing asset, so retry with a fresh suffix.
    for attempt in 0..8u32 {
        let candidate = if attempt == 0 {
            name.clone()
        } else {
            format!("img-{stamp}-{short}{attempt}.{extension}")
        };
        let path = directory.join(&candidate);
        match File::options().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                let written = file.write_all(bytes).and_then(|()| file.sync_all());
                drop(file);
                if let Err(error) = written {
                    let _ = fs::remove_file(&path);
                    return Err(error.into());
                }
                return Ok(format!("assets/{candidate}"));
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(tr("无法保存图片。", "The image could not be saved.").into())
}

/* ------------------------------------------------------------- scratch assets */

/// Where a scratch document keeps the screenshots pasted before it had a file:
/// `<data_dir>/scratch-assets/<doc_id>`.
pub fn scratch_asset_dir(data_dir: &Path, doc_id: i64) -> PathBuf {
    data_dir.join("scratch-assets").join(doc_id.to_string())
}

fn prepare_scratch_dir(base: &Path) -> Result<()> {
    fs::create_dir_all(base)?;
    let metadata = fs::symlink_metadata(base)?;
    if crate::folders::is_disallowed_reparse_point_with_meta(base, &metadata)? {
        return Err(tr(
            "图片暂存目录是链接，已拒绝写入。",
            "The image scratch folder is a link; writing into it was refused.",
        )
        .into());
    }
    Ok(())
}

/// Store a pasted screenshot for a document that has no file on disk yet.
pub fn save_scratch_image(data_dir: &Path, doc_id: i64, bytes: &[u8]) -> Result<String> {
    let base = scratch_asset_dir(data_dir, doc_id);
    prepare_scratch_dir(&base)?;
    save_document_image(&base, bytes)
}

/// Read one scratch screenshot back; the same sandbox rules as a linked document apply.
pub fn read_scratch_asset(data_dir: &Path, doc_id: i64, relative: &str) -> Result<String> {
    read_document_asset(&scratch_asset_dir(data_dir, doc_id), relative)
}

/// Remove the scratch folder of a document, and its parent when it is left empty.
///
/// A junction or symlink squatting on that path is unlinked itself, never traversed, so the
/// cleanup can never delete anything outside the data directory.
pub fn remove_scratch_assets(data_dir: &Path, doc_id: i64) -> Result<()> {
    let base = scratch_asset_dir(data_dir, doc_id);
    let Ok(metadata) = fs::symlink_metadata(&base) else {
        return Ok(());
    };
    if crate::folders::is_disallowed_reparse_point_with_meta(&base, &metadata)? {
        let _ = fs::remove_dir(&base);
        return Ok(());
    }
    fs::remove_dir_all(&base)?;
    if let Some(parent) = base.parent() {
        // Only succeeds while the folder is empty, which is exactly the intent.
        let _ = fs::remove_dir(parent);
    }
    Ok(())
}

/// One plain image file name: no separators, no `..`, and a whitelisted extension.
pub fn is_asset_file_name(name: &str) -> bool {
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains('\0') {
        return false;
    }
    let path = Path::new(name);
    let mut components = path.components();
    if !matches!(components.next(), Some(Component::Normal(_))) || components.next().is_some() {
        return false;
    }
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| asset_mime(extension).is_some())
}

fn numbered_asset_name(name: &str, attempt: u32) -> String {
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("image");
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("png");
    format!("{stem}-{attempt}.{extension}")
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Decode `%XX` UTF-8 escapes so references like `fig%201.png` or `%E5%9B%BE.png` match disk
/// filenames even when Markdown writers percent-encode spaces or non-ASCII characters.
fn percent_decode_lossy(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut index = 0;
    let mut pending = Vec::new();
    let flush = |pending: &mut Vec<u8>, out: &mut String| {
        if !pending.is_empty() {
            out.push_str(&String::from_utf8_lossy(pending));
            pending.clear();
        }
    };
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[index + 1]), hex_val(bytes[index + 2])) {
                pending.push((hi << 4) | lo);
                index += 3;
                continue;
            }
        }
        flush(&mut pending, &mut out);
        if let Some(ch) = input[index..].chars().next() {
            out.push(ch);
            index += ch.len_utf8();
        } else {
            break;
        }
    }
    flush(&mut pending, &mut out);
    out
}

/// Canonicalize `<dir>/assets` only when it is a real directory inside `dir`, never a symlink
/// or junction escaping the document folder.
fn verified_assets_dir(dir: &Path) -> Result<Option<PathBuf>> {
    let base = match dunce::canonicalize(dir) {
        Ok(base) => base,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let assets = base.join("assets");
    let metadata = match fs::symlink_metadata(&assets) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if crate::folders::is_disallowed_reparse_point_with_meta(&assets, &metadata)? {
        return Err(tr(
            "图片目录是链接，已拒绝访问。",
            "The image folder is a link; access was refused.",
        )
        .into());
    }
    if !metadata.is_dir() {
        return Ok(None);
    }
    let canonical = dunce::canonicalize(&assets)?;
    if !crate::folders::is_within(&canonical, &base) {
        return Err(tr(
            "图片目录不在文档所在文件夹内。",
            "The image folder is outside the document's folder.",
        )
        .into());
    }
    Ok(Some(canonical))
}

/// Every image in `<dir>/assets` that no Markdown body in `dir` mentions.
///
/// The test is deliberately conservative: a name that appears anywhere in any body (including
/// case-folded and percent-decoded forms) counts as referenced, so a shared stem (`img-1.png`
/// inside `img-10.png`) can only ever keep a file, never delete one that is still in use.
pub fn unused_assets(dir: &Path, bodies: &[String]) -> Result<Vec<String>> {
    let Some(assets) = verified_assets_dir(dir)? else {
        return Ok(Vec::new());
    };
    let mut names = Vec::new();
    for entry in fs::read_dir(&assets)? {
        let entry = entry?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)?;
        if crate::folders::is_disallowed_reparse_point_with_meta(&path, &metadata)?
            || !metadata.is_file()
        {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !is_asset_file_name(&name) {
            continue;
        }
        names.push(name);
    }
    names.sort();
    let searchable: Vec<(String, String)> = bodies
        .iter()
        .map(|body| {
            (
                body.to_lowercase(),
                percent_decode_lossy(body).to_lowercase(),
            )
        })
        .collect();
    Ok(names
        .into_iter()
        .filter(|name| {
            let needle = name.to_lowercase();
            !searchable
                .iter()
                .any(|(raw, decoded)| raw.contains(&needle) || decoded.contains(&needle))
        })
        .collect())
}

/// Delete plain image names below `<dir>/assets`. Every name is validated before any unlink, so
/// a rejected name can never leave the folder half-cleaned.
pub fn delete_assets(dir: &Path, names: &[String]) -> Result<usize> {
    for name in names {
        if !is_asset_file_name(name) {
            return Err(tr("图片文件名无效。", "Invalid image file name.").into());
        }
    }
    let Some(assets) = verified_assets_dir(dir)? else {
        return Ok(0);
    };
    let mut removed = 0;
    for name in names {
        let path = assets.join(name);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        if crate::folders::is_disallowed_reparse_point_with_meta(&path, &metadata)?
            || !metadata.is_file()
        {
            return Err(tr(
                "图片文件是链接，已拒绝删除。",
                "The image file is a link or not a regular file; deletion was refused.",
            )
            .into());
        }
        fs::remove_file(&path)?;
        removed += 1;
    }
    Ok(removed)
}

/// Rewrite `assets/<old>` references to `assets/<new>` in a single left-to-right pass so
/// colliding renames such as `(a.png -> a-2.png)` and `(a-2.png -> a-3.png)` never chain.
pub fn rewrite_asset_references(body: &str, renames: &[(String, String)]) -> Option<String> {
    if renames.is_empty() || !body.contains("assets/") {
        return None;
    }
    let mut replacements: Vec<(String, String)> = renames
        .iter()
        .map(|(old, new)| (format!("assets/{old}"), format!("assets/{new}")))
        .collect();
    replacements.sort_by_key(|left| std::cmp::Reverse(left.0.len()));

    let mut out = String::with_capacity(body.len());
    let mut cursor = 0;
    let mut changed = false;
    while let Some(rel) = body[cursor..].find("assets/") {
        let pos = cursor + rel;
        out.push_str(&body[cursor..pos]);
        if let Some((from, to)) = replacements
            .iter()
            .find(|(from, _)| body[pos..].starts_with(from.as_str()))
        {
            out.push_str(to);
            cursor = pos + from.len();
            changed = true;
        } else {
            out.push_str("assets/");
            cursor = pos + "assets/".len();
        }
    }
    if !changed {
        return None;
    }
    out.push_str(&body[cursor..]);
    Some(out)
}

/// Move the screenshots of a scratch document into `<target_dir>/assets` on first save.
///
/// Every copy is read back before its source is unlinked, a name already taken by different
/// bytes gets a numbered suffix (and is reported, so the caller can rewrite the references),
/// and an identical file already sitting there is simply adopted.
pub fn adopt_scratch_assets(
    data_dir: &Path,
    doc_id: i64,
    target_dir: &Path,
) -> Result<Vec<(String, String)>> {
    let source = scratch_asset_dir(data_dir, doc_id).join("assets");
    if !source.is_dir() {
        remove_scratch_assets(data_dir, doc_id)?;
        return Ok(Vec::new());
    }
    let target = dunce::canonicalize(target_dir)?;
    let destination = target.join("assets");
    if let Ok(metadata) = fs::symlink_metadata(&destination) {
        if crate::folders::is_disallowed_reparse_point_with_meta(&destination, &metadata)? {
            return Err(tr(
                "目标图片目录是链接，已拒绝写入。",
                "The target image folder is a link; the move was refused.",
            )
            .into());
        }
    }
    fs::create_dir_all(&destination)?;
    let canonical_dest = dunce::canonicalize(&destination)?;
    if !crate::folders::is_within(&canonical_dest, &target) {
        return Err(tr(
            "目标图片目录不在文档所在文件夹内。",
            "The target image folder is outside the document's folder.",
        )
        .into());
    }
    let mut renames = Vec::new();
    for entry in fs::read_dir(&source)? {
        let entry = entry?;
        let source_path = entry.path();
        let entry_meta = fs::symlink_metadata(&source_path)?;
        if crate::folders::is_disallowed_reparse_point_with_meta(&source_path, &entry_meta)?
            || !entry_meta.is_file()
        {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !is_asset_file_name(&name) {
            continue;
        }
        if entry_meta.len() > MAX_DOCUMENT_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "The document asset exceeds the 20 MiB size limit",
            )
            .into());
        }
        let bytes = read_bounded(&mut File::open(&source_path)?)?;
        let mut attempt = 1u32;
        let mut candidate_name = name.clone();
        let mut renamed_to = None;
        loop {
            let candidate = canonical_dest.join(&candidate_name);
            if let Ok(metadata) = fs::symlink_metadata(&candidate) {
                if crate::folders::is_disallowed_reparse_point_with_meta(&candidate, &metadata)? {
                    return Err(tr(
                        "目标图片文件是链接，已拒绝写入。",
                        "The target image file is a link; writing was refused.",
                    )
                    .into());
                }
                if metadata.is_file()
                    && fs::read(&candidate).is_ok_and(|existing| existing == bytes)
                {
                    // The very same image is already there: adopt it and drop the scratch copy.
                    break;
                }
            } else {
                match File::options()
                    .write(true)
                    .create_new(true)
                    .open(&candidate)
                {
                    Ok(mut file) => {
                        let written = file.write_all(&bytes).and_then(|()| file.sync_all());
                        drop(file);
                        if let Err(error) = written {
                            let _ = fs::remove_file(&candidate);
                            return Err(error.into());
                        }
                        if fs::read(&candidate)? != bytes {
                            let _ = fs::remove_file(&candidate);
                            return Err(tr(
                                "迁入图片校验失败，已保留暂存副本。",
                                "The copied image failed verification; the scratch copy was kept.",
                            )
                            .into());
                        }
                        if candidate_name != name {
                            renamed_to = Some(candidate_name);
                        }
                        break;
                    }
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(error.into()),
                }
            }
            attempt = attempt.saturating_add(1);
            if attempt > 32 {
                return Err(tr(
                    "目标图片目录中同名文件过多。",
                    "Too many files with that name in the target image folder.",
                )
                .into());
            }
            candidate_name = numbered_asset_name(&name, attempt);
        }
        fs::remove_file(&source_path)?;
        if let Some(chosen) = renamed_to {
            renames.push((name, chosen));
        }
    }
    remove_scratch_assets(data_dir, doc_id)?;
    Ok(renames)
}

/// Resolve a relative document link against `base`, confined to `scope`.
///
/// `./ch02.md` and `.\\ch02.md` are the usual way to write a sibling link, so the leading current
/// directory is dropped before the components are checked. Everything else — `..`, a drive
/// letter, an absolute or UNC path, a symlink, a non-document extension, or a target that leaves
/// `scope` — is refused before a single byte is read.
pub fn resolve_relative_link(base: &Path, scope: Option<&Path>, relative: &str) -> Result<PathBuf> {
    let raw = relative.trim();
    let raw = raw
        .strip_prefix("./")
        .or_else(|| raw.strip_prefix(".\\"))
        .unwrap_or(raw);
    let relative = Path::new(raw);
    ensure_no_reparse_points(base, relative)?;
    let target = crate::folders::path_in_folder(base, relative)?;
    let extension = target
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    if !matches!(extension.as_deref(), Some("md" | "txt")) {
        return Err(tr(
            "只能打开 .md 或 .txt 链接。",
            "Only .md and .txt links can be opened.",
        )
        .into());
    }
    if let Some(scope) = scope {
        let scope = dunce::canonicalize(scope)?;
        if !crate::folders::same_path_ci(&target, &scope)
            && !crate::folders::is_within(&target, &scope)
        {
            return Err(tr(
                "链接指向工作区之外的文件。",
                "The link points outside the workspace folder.",
            )
            .into());
        }
    }
    Ok(target)
}

/// Refuse a symlink or junction anywhere between `base` and `relative`, before canonicalisation
/// could silently follow it out of the allowed folder.
pub fn ensure_no_reparse_points(base: &Path, relative: &Path) -> Result<()> {
    let mut cursor = dunce::canonicalize(base)?;
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(tr("路径无效。", "Invalid path.").into());
        };
        cursor.push(name);
        if let Ok(metadata) = fs::symlink_metadata(&cursor) {
            if crate::folders::is_disallowed_reparse_point_with_meta(&cursor, &metadata)? {
                return Err(tr(
                    "符号链接和目录联接不能在此打开。",
                    "Symlinks and junctions cannot be opened here.",
                )
                .into());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        chunks::Edit,
        storage::{Library, Place, Session, StageDocument},
    };

    const GB: &[u8] = b"\xd6\xd0\xce\xc4\n";

    #[test]
    fn publishes_gb18030_lf_then_converts_to_utf8() -> Result<()> {
        let root = tempfile::tempdir()?;
        let library = Library::open(root.path(), root.path())?;
        let path = root.path().join("稿件.txt");
        fs::write(&path, GB)?;
        library.access(|Session { db, tracked }| {
            let id = open_disk_file(db, tracked, &path)?.id;
            library.stage(
                db,
                &StageDocument {
                    doc_id: id,
                    tab_id: 0,
                    base_version: 0,
                    token: "append".into(),
                    utf16_length: 3,
                    edits: vec![Edit {
                        from: 3,
                        to: 3,
                        insert: "新".into(),
                    }],
                    place: Place::default(),
                },
                false,
            )?;
            assert_eq!(publish(db, tracked, id, None)?.encoding, Encoding::Gb18030);
            assert_eq!(fs::read(&path)?, b"\xd6\xd0\xce\xc4\n\xd0\xc2");
            assert_eq!(convert_to_utf8(db, tracked, id)?.encoding, Encoding::Utf8);
            assert_eq!(fs::read(&path)?, "中文\n新".as_bytes());
            assert!(!storage::document_summary(db, id)?.pending);
            Ok(())
        })
    }

    #[test]
    fn renames_without_clobbering_and_can_change_case() -> Result<()> {
        let root = tempfile::tempdir()?;
        let library = Library::open(root.path(), root.path())?;
        let original = root.path().join("draft.txt");
        fs::write(&original, "original")?;
        fs::write(root.path().join("disk.txt"), "disk")?;
        library.access(|Session { db, tracked }| {
            let id = open_disk_file(db, tracked, &original)?.id;
            let other = create_file_in_folder(db, tracked, root.path(), "other")?;
            fs::remove_file(root.path().join("other.txt"))?;
            assert!(rename_linked(db, tracked, id, "other.txt").is_err());
            assert!(rename_linked(db, tracked, id, "disk.txt").is_err());
            assert_eq!(
                rename_linked(db, tracked, id, "Draft.TXT")?.name.as_deref(),
                Some("Draft.TXT")
            );
            assert!(fs::read_dir(root.path())?
                .filter_map(|e| e.ok())
                .any(|e| e.file_name() == "Draft.TXT"));
            assert_eq!(
                rename_linked(db, tracked, id, "final")?.name.as_deref(),
                Some("final.txt")
            );
            assert_eq!(fs::read(root.path().join("final.txt"))?, b"original");
            assert_eq!(
                storage::document_summary(db, other)?.name.as_deref(),
                Some("other.txt")
            );
            Ok(())
        })
    }

    /// Renaming must fall back to the *source* extension, not the hardcoded plain-text one, so a
    /// Markdown document never silently turns into `.txt`.
    #[test]
    fn rename_preserves_source_extension_unless_explicitly_changed() -> Result<()> {
        let root = tempfile::tempdir()?;
        let library = Library::open(root.path(), root.path())?;
        fs::write(root.path().join("note.md"), "# note")?;
        fs::write(root.path().join("plain.txt"), "plain")?;
        library.access(|Session { db, tracked }| {
            let markdown = open_disk_file(db, tracked, &root.path().join("note.md"))?.id;
            let plain = open_disk_file(db, tracked, &root.path().join("plain.txt"))?.id;
            assert_eq!(
                rename_linked(db, tracked, markdown, "renamed")?
                    .name
                    .as_deref(),
                Some("renamed.md")
            );
            assert!(root.path().join("renamed.md").exists());
            assert!(!root.path().join("note.md").exists());
            assert_eq!(
                rename_linked(db, tracked, markdown, "renamed.txt")?
                    .name
                    .as_deref(),
                Some("renamed.txt")
            );
            assert!(root.path().join("renamed.txt").exists());
            assert!(!root.path().join("renamed.md").exists());
            assert_eq!(
                rename_linked(db, tracked, plain, "plain-renamed")?
                    .name
                    .as_deref(),
                Some("plain-renamed.txt")
            );
            assert!(root.path().join("plain-renamed.txt").exists());
            Ok(())
        })
    }

    #[test]
    fn creates_empty_file_and_requires_destination_for_scratch() -> Result<()> {
        let root = tempfile::tempdir()?;
        let library = Library::open(root.path(), root.path())?;
        library.access(|Session { db, tracked }| {
            let id = create_file_in_folder(db, tracked, root.path(), "章一")?;
            let path = root.path().join("章一.txt");
            assert_eq!(fs::read(&path)?, b"");
            assert!(create_file_in_folder(db, tracked, root.path(), "章一.TXT").is_err());
            assert!(create_file_in_folder(db, tracked, root.path(), "NUL").is_err());
            let draft = storage::insert_scratch(db)?;
            assert!(publish(db, tracked, draft, None).is_err());
            assert!(publish(db, tracked, draft, Some(&path)).is_err());
            let saved = publish(db, tracked, draft, Some(&root.path().join("draft.txt")))?;
            assert!(!saved.is_draft);
            delete_document_permanently(db, tracked, id, &dunce::canonicalize(&path)?)?;
            assert!(!path.exists());
            assert!(storage::document_summary(db, id).is_err());
            Ok(())
        })
    }

    #[test]
    fn refreshes_clean_disk_changes_and_preserves_pending_edits() -> Result<()> {
        let root = tempfile::tempdir()?;
        let library = Library::open(root.path(), root.path())?;
        let path = root.path().join("disk.txt");
        fs::write(&path, "original")?;
        library.access(|Session { db, tracked }| {
            let id = open_disk_file(db, tracked, &path)?.id;
            fs::write(&path, "refresh")?;
            let reopened = open_disk_file(db, tracked, &path)?;
            assert_eq!(reopened.id, id);
            let reloaded_version = reopened.reloaded_version.expect("reload version");
            assert_eq!(reloaded_version, 1);
            assert_eq!(chunks::read_body(db, id)?, "refresh");
            library.stage(
                db,
                &StageDocument {
                    doc_id: id,
                    tab_id: 0,
                    base_version: reloaded_version,
                    token: "edit".into(),
                    utf16_length: 7,
                    edits: vec![Edit {
                        from: 0,
                        to: 7,
                        insert: "local".into(),
                    }],
                    place: Place::default(),
                },
                false,
            )?;
            fs::write(&path, "external")?;
            assert!(open_disk_file(db, tracked, &path)?
                .reloaded_version
                .is_none());
            assert!(publish(db, tracked, id, None).is_err());
            assert!(convert_to_utf8(db, tracked, id).is_err());
            assert_eq!(fs::read(&path)?, b"external");
            assert_eq!(chunks::read_body(db, id)?, "local");
            Ok(())
        })
    }

    fn path_text(path: PathBuf) -> Result<String> {
        Ok(dunce::canonicalize(path)?.to_string_lossy().into_owned())
    }

    /// Every workspace mutation must leave SQLite pointing at the file that actually exists,
    /// including the files inside a renamed or moved folder.
    #[test]
    fn workspace_operations_keep_document_paths_in_sync() -> Result<()> {
        let root = tempfile::tempdir()?;
        let library = Library::open(root.path(), root.path())?;
        fs::create_dir(root.path().join("卷一"))?;
        fs::write(root.path().join("卷一").join("章一.md"), "# 一")?;
        fs::write(root.path().join("草稿.txt"), "草稿")?;
        fs::write(root.path().join("未打开.txt"), "x")?;
        library.access(|Session { db, tracked }| {
            let chapter =
                open_disk_file(db, tracked, &root.path().join("卷一").join("章一.md"))?.id;
            let draft = open_disk_file(db, tracked, &root.path().join("草稿.txt"))?.id;

            // A folder is created, and a duplicate or a reserved device name is refused.
            let created = create_directory_in_folder(root.path(), None, "卷二")?;
            assert!(created.is_dir());
            assert!(create_directory_in_folder(root.path(), None, "卷二").is_err());
            assert!(create_directory_in_folder(root.path(), None, "NUL").is_err());

            // Renaming a file nobody has open touches no document.
            let change =
                rename_workspace_path(db, tracked, root.path(), Path::new("未打开.txt"), "已改名")?;
            assert_eq!(change.relative, Path::new("已改名.txt"));
            assert!(change.documents.is_empty());
            assert!(root.path().join("已改名.txt").is_file());
            assert!(!root.path().join("未打开.txt").exists());

            // Renaming an open file keeps its extension and follows it in `documents`.
            let change =
                rename_workspace_path(db, tracked, root.path(), Path::new("草稿.txt"), "终稿")?;
            assert_eq!(change.relative, Path::new("终稿.txt"));
            assert_eq!(change.documents, [draft]);
            let renamed = path_text(root.path().join("终稿.txt"))?;
            assert_eq!(
                storage::document_summary(db, draft)?.path.as_deref(),
                Some(renamed.as_str())
            );

            // Renaming a folder rewrites every document stored below it.
            let change =
                rename_workspace_path(db, tracked, root.path(), Path::new("卷一"), "第一卷")?;
            assert_eq!(change.relative, Path::new("第一卷"));
            assert_eq!(change.documents, [chapter]);
            let chapter_path = root.path().join("第一卷").join("章一.md");
            let renamed = path_text(chapter_path.clone())?;
            assert_eq!(
                storage::document_summary(db, chapter)?.path.as_deref(),
                Some(renamed.as_str())
            );
            assert_eq!(
                tracked.save_path(db, chapter)?,
                Some(dunce::canonicalize(&chapter_path)?)
            );

            // Moving an open file into a subfolder keeps the same document id.
            let change = move_workspace_path(
                db,
                tracked,
                root.path(),
                Path::new("终稿.txt"),
                Some(Path::new("卷二")),
            )?;
            assert_eq!(change.relative, Path::new("卷二").join("终稿.txt"));
            assert_eq!(change.documents, [draft]);
            assert!(root.path().join("卷二").join("终稿.txt").is_file());
            assert!(!root.path().join("终稿.txt").exists());

            // A file that is not open is simply deleted, and no document goes with it.
            assert_eq!(
                delete_workspace_path(
                    db,
                    tracked,
                    root.path(),
                    Path::new("已改名.txt"),
                    &root.path().join("已改名.txt"),
                )?,
                None
            );
            assert!(!root.path().join("已改名.txt").exists());

            // An open file goes through the full permanent delete, and reports which document
            // the caller now has to close and broadcast.
            let moved = root.path().join("卷二").join("终稿.txt");
            assert_eq!(
                delete_workspace_path(
                    db,
                    tracked,
                    root.path(),
                    Path::new("卷二/终稿.txt"),
                    &moved
                )?,
                Some(draft)
            );
            assert!(!moved.exists());
            assert!(storage::document_summary(db, draft).is_err());

            // An empty folder may go; a populated one never does.
            fs::create_dir(root.path().join("空"))?;
            assert_eq!(
                delete_workspace_path(
                    db,
                    tracked,
                    root.path(),
                    Path::new("空"),
                    &root.path().join("空"),
                )?,
                None
            );
            assert!(!root.path().join("空").exists());
            assert!(delete_workspace_path(
                db,
                tracked,
                root.path(),
                Path::new("第一卷"),
                &root.path().join("第一卷"),
            )
            .is_err());
            assert!(root.path().join("第一卷").join("章一.md").is_file());

            // Traversal, a stale expected path and moving a folder into itself are all refused.
            for relative in ["..\\outside.txt", "../outside.txt", "C:\\Windows\\win.txt"] {
                assert!(
                    rename_workspace_path(db, tracked, root.path(), Path::new(relative), "x")
                        .is_err(),
                    "{relative:?}"
                );
            }
            assert!(delete_workspace_path(
                db,
                tracked,
                root.path(),
                Path::new("第一卷"),
                &root.path().join("别的"),
            )
            .is_err());
            assert!(move_workspace_path(
                db,
                tracked,
                root.path(),
                Path::new("第一卷"),
                Some(Path::new("第一卷")),
            )
            .is_err());
            Ok(())
        })
    }

    /// Deleting a document cascades away every viewport of it, so each window that had one
    /// active must fall back to a surviving sibling tab — never to a dangling `tab_id`.
    #[test]
    fn deleting_a_multi_viewport_document_retires_every_window_activation() -> Result<()> {
        use crate::windows::session::{self, WindowSession, WindowTab};
        let root = tempfile::tempdir()?;
        let library = Library::open(root.path(), root.path())?;
        let path = root.path().join("doomed.txt");
        fs::write(&path, "bye")?;
        library.access(|Session { db, tracked }| {
            let doomed = open_disk_file(db, tracked, &path)?.id;
            let keep = root.path().join("keep.txt");
            fs::write(&keep, "stay")?;
            let survivor_id = open_disk_file(db, tracked, &keep)?.id;

            // editor-1 shows the doomed document twice and keeps a sibling tab behind it.
            let mut first = WindowSession::new("editor-1".into());
            first.insert_tab(WindowTab::new(doomed, false), 0);
            first.insert_tab(WindowTab::new(doomed, false), 1);
            first.insert_tab(WindowTab::new(survivor_id, false), 2);
            session::save(db, &mut first)?;
            // editor-2 has only doomed viewports, so its activation must become NULL.
            let mut second = WindowSession::new("editor-2".into());
            second.insert_tab(WindowTab::new(doomed, true), 0);
            session::save(db, &mut second)?;

            let doomed_tabs: Vec<i64> = first
                .tabs
                .iter()
                .filter(|tab| tab.doc_id == doomed)
                .map(|tab| tab.tab_id)
                .collect();
            assert_eq!(doomed_tabs.len(), 2);
            first.activate(doomed_tabs[1])?;
            session::save(db, &mut first)?;

            delete_document_permanently(db, tracked, doomed, &dunce::canonicalize(&path)?)?;
            assert!(!path.exists());

            let first = session::require(db, "editor-1")?;
            assert_eq!(first.tabs.len(), 1);
            assert_eq!(first.tabs[0].doc_id, survivor_id);
            assert_eq!(first.active_tab, Some(first.tabs[0].tab_id));
            assert_eq!(first.active_doc, Some(survivor_id));

            let second = session::require(db, "editor-2")?;
            assert!(second.tabs.is_empty());
            assert_eq!(second.active_tab, None);
            assert_eq!(second.active_doc, None);
            Ok(())
        })
    }

    /// Windows resolves a path case-insensitively, so the path stored in SQLite may drift from
    /// the case of the directory that actually holds the file. Renaming that folder must still
    /// rewrite every document below it instead of failing on an exact prefix match.
    #[test]
    fn relocating_a_folder_tolerates_a_stored_path_whose_case_drifted() -> Result<()> {
        let root = tempfile::tempdir()?;
        let library = Library::open(root.path(), root.path())?;
        let folder = root.path().join("Volume");
        fs::create_dir(&folder)?;
        fs::write(folder.join("chapter.md"), "# 一")?;
        library.access(|Session { db, tracked }| {
            let id = open_disk_file(db, tracked, &folder.join("chapter.md"))?.id;
            let source = dunce::canonicalize(&folder)?;
            // Store the very same file under a path whose directory case no longer matches disk.
            let drifted = source
                .parent()
                .expect("the folder has a parent")
                .join("VOLUME")
                .join("chapter.md");
            documents::relink_path(db, id, &drifted)?;
            assert!(
                drifted.strip_prefix(&source).is_err(),
                "an exact prefix match must fail, otherwise this proves nothing"
            );

            let change =
                rename_workspace_path(db, tracked, root.path(), Path::new("Volume"), "Tome")?;
            assert_eq!(change.documents, [id]);
            let moved = root.path().join("Tome").join("chapter.md");
            assert!(moved.is_file());
            let expected = path_text(moved)?;
            assert_eq!(
                storage::document_summary(db, id)?.path.as_deref(),
                Some(expected.as_str())
            );
            Ok(())
        })
    }

    #[test]
    fn deletes_readonly_document_permanently_without_leaving_db_inconsistent() -> Result<()> {
        let root = tempfile::tempdir()?;
        let library = Library::open(root.path(), root.path())?;
        let path = root.path().join("readonly.txt");
        fs::write(&path, "locked")?;
        library.access(|Session { db, tracked }| {
            let id = open_disk_file(db, tracked, &path)?.id;
            let mut perms = fs::metadata(&path)?.permissions();
            perms.set_readonly(true);
            fs::set_permissions(&path, perms)?;

            delete_document_permanently(db, tracked, id, &dunce::canonicalize(&path)?)?;
            assert!(!path.exists());
            assert!(storage::document_summary(db, id).is_err());
            Ok(())
        })
    }

    #[test]
    fn utf8_document_starting_with_bom_char_never_doubles_bom() -> Result<()> {
        let root = tempfile::tempdir()?;
        let library = Library::open(root.path(), root.path())?;
        library.access(|Session { db, tracked }| {
            // Case 1: LF scratch doc starting with U+FEFF published as UTF-8, then edited and re-saved.
            let id = storage::insert_scratch_with_body(db, "\u{feff}hello")?;
            let path = root.path().join("zwnbsp-lf.txt");
            let first = publish(db, tracked, id, Some(&path))?;
            assert_eq!(first.encoding, Encoding::Utf8);
            assert_eq!(fs::read(&path)?, "\u{feff}hello".as_bytes());

            storage::replace_content(db, id, "\u{feff}world")?;
            let second = publish(db, tracked, id, None)?;
            assert_eq!(second.encoding, Encoding::Utf8);
            assert_eq!(fs::read(&path)?, "\u{feff}world".as_bytes());

            // Case 2: CRLF UTF-8 baseline where user prepends U+FEFF.
            let crlf_path = root.path().join("zwnbsp-crlf.txt");
            fs::write(&crlf_path, b"first\r\nsecond")?;
            let crlf_id = open_disk_file(db, tracked, &crlf_path)?.id;
            storage::replace_content(db, crlf_id, "\u{feff}first\nsecond")?;
            assert_eq!(
                publish(db, tracked, crlf_id, None)?.encoding,
                Encoding::Utf8
            );
            assert_eq!(fs::read(&crlf_path)?, b"\xef\xbb\xbffirst\r\nsecond");

            storage::replace_content(db, crlf_id, "\u{feff}first\nthird")?;
            assert_eq!(
                publish(db, tracked, crlf_id, None)?.encoding,
                Encoding::Utf8
            );
            assert_eq!(fs::read(&crlf_path)?, b"\xef\xbb\xbffirst\r\nthird");
            Ok(())
        })
    }

    #[test]
    fn save_as_back_to_missing_original_path_writes_fresh_file() -> Result<()> {
        let root = tempfile::tempdir()?;
        let library = Library::open(root.path(), root.path())?;
        let path = root.path().join("vanished.txt");
        fs::write(&path, "initial")?;
        library.access(|Session { db, tracked }| {
            let id = open_disk_file(db, tracked, &path)?.id;
            storage::replace_content(db, id, "recovered")?;
            fs::remove_file(&path)?;

            // Plain save still reports missing external change.
            assert!(publish(db, tracked, id, None)
                .expect_err("plain save detects missing")
                .is_external_change());

            // Explicit Save As back to the same missing path writes the fresh file.
            let saved = publish(db, tracked, id, Some(&path))?;
            assert!(!saved.pending);
            assert_eq!(fs::read(&path)?, b"recovered");
            Ok(())
        })
    }

    #[test]
    fn workspace_guards_refuse_unsupported_extensions_ignored_dirs_and_symlinks() -> Result<()> {
        let root = tempfile::tempdir()?;
        let library = Library::open(root.path(), root.path())?;
        let real_dir = root.path().join("real_dir");
        let dest_dir = root.path().join("dest_dir");
        fs::create_dir(&real_dir)?;
        fs::create_dir(&dest_dir)?;
        fs::write(real_dir.join("chapter.txt"), "content")?;
        fs::write(root.path().join("real.txt"), "hello")?;
        fs::write(root.path().join("binary.exe"), "bin")?;
        let git_dir = root.path().join(".git");
        fs::create_dir(&git_dir)?;
        fs::write(git_dir.join("config.txt"), "git")?;

        library.access(|Session { db, tracked }| {
            assert!(move_workspace_path(
                db,
                tracked,
                root.path(),
                Path::new("binary.exe"),
                Some(Path::new("dest_dir")),
            )
            .is_err());
            assert!(delete_workspace_path(
                db,
                tracked,
                root.path(),
                Path::new("binary.exe"),
                &root.path().join("binary.exe"),
            )
            .is_err());
            assert!(root.path().join("binary.exe").exists());

            assert!(move_workspace_path(
                db,
                tracked,
                root.path(),
                Path::new(".git/config.txt"),
                Some(Path::new("dest_dir")),
            )
            .is_err());
            assert!(delete_workspace_path(
                db,
                tracked,
                root.path(),
                Path::new(".git/config.txt"),
                &git_dir.join("config.txt"),
            )
            .is_err());
            assert!(git_dir.join("config.txt").exists());

            // Junction inside workspace pointing to `real_dir` must be refused without touching `real_dir`.
            let junction = root.path().join("link_dir");
            let status = std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(&junction)
                .arg(&real_dir)
                .status()?;
            if status.success() {
                assert!(rename_workspace_path(
                    db,
                    tracked,
                    root.path(),
                    Path::new("link_dir"),
                    "moved_link"
                )
                .is_err());
                assert!(move_workspace_path(
                    db,
                    tracked,
                    root.path(),
                    Path::new("link_dir"),
                    Some(Path::new("dest_dir")),
                )
                .is_err());
                assert!(delete_workspace_path(
                    db,
                    tracked,
                    root.path(),
                    Path::new("link_dir"),
                    &real_dir,
                )
                .is_err());
                assert!(real_dir.join("chapter.txt").is_file());
            }
            Ok(())
        })
    }

    #[test]
    fn renaming_a_folder_syncs_documents_beyond_260_chars() -> Result<()> {
        let root = tempfile::tempdir()?;
        let library = Library::open(root.path(), root.path())?;
        let deep_rel = PathBuf::from("Volume")
            .join("a".repeat(90))
            .join("b".repeat(90))
            .join("c".repeat(90));
        let deep_dir = root.path().join(&deep_rel);
        fs::create_dir_all(&deep_dir)?;
        let doc_path = deep_dir.join("chapter.md");
        fs::write(&doc_path, "# deep")?;

        library.access(|Session { db, tracked }| {
            let id = open_disk_file(db, tracked, &doc_path)?.id;
            let change =
                rename_workspace_path(db, tracked, root.path(), Path::new("Volume"), "Tome")?;
            assert_eq!(change.documents, [id]);
            let moved_path = root
                .path()
                .join("Tome")
                .join("a".repeat(90))
                .join("b".repeat(90))
                .join("c".repeat(90))
                .join("chapter.md");
            assert!(dunce::canonicalize(&moved_path)?.is_file());
            let stored = storage::document_summary(db, id)?
                .path
                .expect("stored path");
            assert!(crate::folders::same_path_ci(
                Path::new(&stored),
                &dunce::canonicalize(&moved_path)?
            ));
            Ok(())
        })
    }
}

#[cfg(test)]
mod asset_tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";

    #[test]
    fn rejects_traversal_absolute_paths_and_unknown_extensions() -> Result<()> {
        let root = tempfile::tempdir()?;
        let base = root.path().join("notes");
        fs::create_dir(&base)?;
        fs::write(base.join("outside.png"), PNG)?;
        for relative in [
            "",
            "../notes/outside.png",
            "..\\notes\\outside.png",
            "assets/../../notes/outside.png",
            "C:\\Windows\\win.png",
            "\\\\server\\share\\a.png",
            "/etc/a.png",
            "assets/a.txt",
            "assets/a.html",
            "assets/a",
        ] {
            assert!(
                resolve_asset_path(&base, relative).is_err(),
                "{relative:?} must be refused"
            );
        }
        Ok(())
    }

    #[test]
    fn rejects_symlinked_escape_and_oversized_files() -> Result<()> {
        let root = tempfile::tempdir()?;
        let base = root.path().join("notes");
        let outside = root.path().join("outside");
        fs::create_dir(&base)?;
        fs::create_dir(&outside)?;
        fs::write(outside.join("secret.png"), PNG)?;
        fs::write(base.join("small.png"), PNG)?;
        // A junction inside the document folder must not widen the readable area.
        if std::os::windows::fs::symlink_dir(&outside, base.join("link")).is_ok() {
            assert!(resolve_asset_path(&base, "link/secret.png").is_err());
        }
        assert!(read_document_asset(&base, "small.png")?.starts_with("data:image/png;base64,"));
        let large = base.join("large.png");
        fs::File::create(&large)?.set_len(ASSET_LIMIT + 1)?;
        assert!(read_document_asset(&base, "large.png").is_err());
        Ok(())
    }

    /// The size ceiling has to survive a file that grows after the metadata check, so the read
    /// itself is bounded rather than trusting `metadata().len()`.
    #[test]
    fn refuses_an_asset_that_outgrows_the_limit() -> Result<()> {
        let root = tempfile::tempdir()?;
        let base = root.path().join("notes");
        fs::create_dir(&base)?;
        let exact = base.join("exact.png");
        fs::File::create(&exact)?.set_len(ASSET_LIMIT)?;
        assert!(read_document_asset(&base, "exact.png").is_ok());
        let over = base.join("over.png");
        fs::File::create(&over)?.set_len(ASSET_LIMIT + 1)?;
        assert!(read_document_asset(&base, "over.png").is_err());
        Ok(())
    }

    #[test]
    fn serves_every_whitelisted_extension_with_its_mime() -> Result<()> {
        let root = tempfile::tempdir()?;
        for (name, mime) in [
            ("a.png", "image/png"),
            ("a.jpg", "image/jpeg"),
            ("a.jpeg", "image/jpeg"),
            ("a.webp", "image/webp"),
            ("a.gif", "image/gif"),
            ("a.bmp", "image/bmp"),
            ("a.svg", "image/svg+xml"),
        ] {
            fs::write(root.path().join(name), b"bytes")?;
            assert!(
                read_document_asset(root.path(), name)?
                    .starts_with(&format!("data:{mime};base64,")),
                "{name}"
            );
        }
        Ok(())
    }

    #[test]
    fn saves_pasted_images_into_a_sibling_assets_folder() -> Result<()> {
        let root = tempfile::tempdir()?;
        for bytes in [
            &b""[..],
            &b"not an image"[..],
            &vec![0u8; ASSET_LIMIT as usize + 1][..],
        ] {
            assert!(save_document_image(root.path(), bytes).is_err());
        }
        let relative = save_document_image(root.path(), PNG)?;
        assert!(relative.starts_with("assets/img-") && relative.ends_with(".png"));
        assert_eq!(fs::read(root.path().join(&relative))?, PNG);
        let jpeg = save_document_image(root.path(), b"\xff\xd8\xff\xe0payload")?;
        assert!(jpeg.ends_with(".jpg"));
        let webp = save_document_image(root.path(), b"RIFF\x00\x00\x00\x00WEBPVP8 ")?;
        assert!(webp.ends_with(".webp"));
        // Two pastes in the same millisecond must not collide.
        assert_ne!(
            save_document_image(root.path(), PNG)?,
            save_document_image(root.path(), PNG)?
        );
        assert!(read_document_asset(root.path(), &relative)?.starts_with("data:image/png;base64,"));
        Ok(())
    }
}

#[cfg(test)]
mod external_tests {
    use super::*;
    use crate::storage::{Library, Session};

    #[test]
    fn external_reload_and_both_resolution_paths_keep_revisions() -> Result<()> {
        let root = tempfile::tempdir()?;
        let library = Library::open(root.path(), root.path())?;
        let path = root.path().join("manuscript.txt");
        fs::write(&path, "first")?;
        library.access(|Session { db, tracked }| {
            let id = open_disk_file(db, tracked, &path)?.id;
            assert!(matches!(
                check_disk(db, tracked, id, false)?,
                DiskCheck::Unchanged
            ));

            // Atomic replacements are common with editors and Git.
            let replacement = root.path().join("replacement.tmp");
            fs::write(&replacement, "second")?;
            fs::rename(replacement, &path)?;
            assert!(matches!(
                check_disk(db, tracked, id, false)?,
                DiskCheck::Reloaded(_)
            ));
            assert_eq!(library.document(db, id)?.body, "second");
            let baseline: Vec<u8> =
                db.query_row("SELECT baseline FROM documents WHERE id=?1", [id], |r| {
                    r.get(0)
                })?;
            assert_eq!(baseline, b"second");
            assert_eq!(archive::read(db, id, 1)?, "first");

            storage::replace_content(db, id, "local")?;
            fs::write(&path, "external")?;
            let DiskCheck::Conflict(conflict) = check_disk(db, tracked, id, false)? else {
                panic!("expected an external conflict");
            };
            assert_eq!(conflict.doc_id, id);
            assert!(conflict.disk_modified.is_some());
            assert_eq!(library.document(db, id)?.body, "local");
            assert!(publish(db, tracked, id, None)
                .expect_err("publish conflict")
                .is_external_change());

            assert!(matches!(
                check_disk(db, tracked, id, true)?,
                DiskCheck::Reloaded(_)
            ));
            assert_eq!(library.document(db, id)?.body, "external");
            assert!(!storage::document_summary(db, id)?.pending);
            assert_eq!(archive::read(db, id, 2)?, "local");

            storage::replace_content(db, id, "mine")?;
            fs::write(&path, "theirs")?;
            assert!(!overwrite_disk(db, tracked, id)?.pending);
            assert_eq!(fs::read(&path)?, b"mine");
            assert_eq!(archive::read(db, id, 3)?, "mine");
            assert_eq!(archive::read(db, id, 4)?, "theirs");
            assert!(matches!(
                check_disk(db, tracked, id, false)?,
                DiskCheck::Unchanged
            ));

            fs::remove_file(&path)?;
            assert!(matches!(
                check_disk(db, tracked, id, false)?,
                DiskCheck::Conflict(ExternalConflict { missing: true, .. })
            ));
            assert_eq!(library.document(db, id)?.body, "mine");
            Ok(())
        })
    }

    #[test]
    fn local_race_hold_survives_reopen_and_blocks_implicit_publish() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("manuscript.txt");
        fs::write(&path, "disk")?;
        let library = Library::open(root.path(), root.path())?;
        let id = library.access(|Session { db, tracked }| {
            let id = open_disk_file(db, tracked, &path)?.id;
            storage::replace_content(db, id, "mine")?;
            hold_external(db, id)?;
            Ok(id)
        })?;
        drop(library);
        let library = Library::open(root.path(), root.path())?;
        library.access(|Session { db, tracked }| {
            assert!(has_external_hold(db, id)?);
            assert!(publish(db, tracked, id, None)
                .expect_err("publish held")
                .is_external_change());
            assert_eq!(fs::read(&path)?, b"disk");
            overwrite_disk(db, tracked, id)?;
            assert!(!has_external_hold(db, id)?);
            assert_eq!(fs::read(&path)?, b"mine");
            Ok(())
        })
    }

    #[test]
    fn force_reload_clears_external_hold_and_allows_subsequent_save() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("manuscript.txt");
        fs::write(&path, "disk v1")?;
        let library = Library::open(root.path(), root.path())?;
        library.access(|Session { db, tracked }| {
            let id = open_disk_file(db, tracked, &path)?.id;
            storage::replace_content(db, id, "mine")?;
            hold_external(db, id)?;
            assert!(has_external_hold(db, id)?);

            fs::write(&path, "disk v2")?;
            assert!(matches!(
                check_disk(db, tracked, id, true)?,
                DiskCheck::Reloaded(_)
            ));
            assert!(!has_external_hold(db, id)?);
            assert_eq!(library.document(db, id)?.body, "disk v2");

            storage::replace_content(db, id, "mine after reload")?;
            let saved = publish(db, tracked, id, None)?;
            assert!(!saved.pending);
            assert_eq!(fs::read(&path)?, b"mine after reload");
            Ok(())
        })
    }
}

#[cfg(test)]
mod scratch_asset_tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";

    #[test]
    fn scratch_images_are_sandboxed_per_document() -> Result<()> {
        let root = tempfile::tempdir()?;
        let data = root.path().join("data");
        fs::create_dir(&data)?;

        let reference = save_scratch_image(&data, 7, PNG)?;
        assert!(reference.starts_with("assets/img-") && reference.ends_with(".png"));
        assert!(read_scratch_asset(&data, 7, &reference)?.starts_with("data:image/png;base64,"));
        // Another document's sandbox is a different folder entirely.
        assert!(read_scratch_asset(&data, 8, &reference).is_err());
        for relative in [
            "../scratch-assets/7/assets/x.png",
            "..\\x.png",
            "assets/../../escape.png",
            "C://Windows//win.png",
            "/etc/a.png",
            "\\\\server\\share\\a.png",
        ] {
            assert!(
                read_scratch_asset(&data, 7, relative).is_err(),
                "{relative:?} must be refused"
            );
        }
        assert!(save_scratch_image(&data, 7, b"not an image").is_err());

        remove_scratch_assets(&data, 7)?;
        assert!(!scratch_asset_dir(&data, 7).exists());
        // Removing something that was never there is a no-op, not an error.
        remove_scratch_assets(&data, 7)?;
        Ok(())
    }

    /// A relative link may only reach a document inside the folder it was written in, and only
    /// `.md` / `.txt`; everything else is refused before the path is even opened.
    #[test]
    fn relative_links_stay_inside_their_folder_and_stay_documents() -> Result<()> {
        let root = tempfile::tempdir()?;
        let book = root.path().join("book");
        let outside = root.path().join("outside");
        fs::create_dir_all(book.join("sub"))?;
        fs::create_dir(&outside)?;
        fs::write(book.join("ch02.md"), "# 二")?;
        fs::write(book.join("sub").join("a.txt"), "a")?;
        fs::write(book.join("run.exe"), "bin")?;
        fs::write(outside.join("secret.md"), "# secret")?;

        let sibling = resolve_relative_link(&book, Some(&book), "./ch02.md")?;
        assert_eq!(sibling, dunce::canonicalize(book.join("ch02.md"))?);
        let nested = resolve_relative_link(&book, Some(book.as_path()), "sub/a.txt")?;
        assert_eq!(nested, dunce::canonicalize(book.join("sub").join("a.txt"))?);
        // `.\` is the same sibling link written by a Windows-minded author.
        assert_eq!(
            resolve_relative_link(&book, None, ".\\ch02.md")?,
            dunce::canonicalize(book.join("ch02.md"))?
        );

        for relative in [
            "../outside/secret.md",
            "..\\outside\\secret.md",
            "C:////Windows////win.ini",
            "/etc/passwd.md",
            "\\\\server\\share\\a.md",
            "run.exe",
            "ch02",
            "",
        ] {
            assert!(
                resolve_relative_link(&book, Some(&book), relative).is_err(),
                "{relative:?} must be refused"
            );
        }
        // Even a legitimate target is refused when the scope is a narrower, different folder.
        assert!(resolve_relative_link(&book, Some(&outside), "./ch02.md").is_err());
        Ok(())
    }

    #[test]
    fn adopting_scratch_images_never_overwrites_a_different_file() -> Result<()> {
        let root = tempfile::tempdir()?;
        let data = root.path().join("data");
        let target = root.path().join("book");
        fs::create_dir_all(&data)?;
        fs::create_dir_all(target.join("assets"))?;

        let reference = save_scratch_image(&data, 3, PNG)?;
        let name = reference.trim_start_matches("assets/").to_owned();
        let taken = b"\x89PNG\r\n\x1a\nanother image";
        fs::write(target.join("assets").join(&name), taken)?;

        let renames = adopt_scratch_assets(&data, 3, &target)?;
        assert_eq!(renames.len(), 1);
        let (old, new) = renames[0].clone();
        assert_eq!(old, name);
        assert_eq!(new, numbered_asset_name(&name, 2));
        assert_eq!(fs::read(target.join("assets").join(&new))?, PNG);
        assert_eq!(fs::read(target.join("assets").join(&name))?, taken);
        assert!(!scratch_asset_dir(&data, 3).exists());

        // The identical image is adopted under its own name, with no rename to report.
        let again = save_scratch_image(&data, 4, PNG)?;
        let again_name = again.trim_start_matches("assets/").to_owned();
        fs::write(target.join("assets").join(&again_name), PNG)?;
        assert!(adopt_scratch_assets(&data, 4, &target)?.is_empty());
        assert_eq!(fs::read(target.join("assets").join(&again_name))?, PNG);
        assert!(!scratch_asset_dir(&data, 4).exists());
        Ok(())
    }

    #[test]
    fn unused_images_are_found_without_touching_a_shared_one() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("book");
        fs::create_dir_all(dir.join("assets"))?;
        for name in ["used.png", "shared.png", "orphan.png"] {
            fs::write(dir.join("assets").join(name), PNG)?;
        }
        fs::write(dir.join("assets").join("notes.txt"), "text")?;

        let bodies = vec![
            "chapter one ![](assets/used.png)".to_owned(),
            "another chapter ![](assets/shared.png)".to_owned(),
        ];
        assert_eq!(unused_assets(&dir, &bodies)?, vec!["orphan.png".to_owned()]);
        assert_eq!(
            unused_assets(&dir, &[])?,
            vec![
                "orphan.png".to_owned(),
                "shared.png".to_owned(),
                "used.png".to_owned()
            ]
        );
        assert!(unused_assets(&root.path().join("missing"), &[])?.is_empty());

        for bad in [
            "../orphan.png",
            "sub/orphan.png",
            "..\\orphan.png",
            "orphan.exe",
            "..",
            "",
            "assets/orphan.png",
        ] {
            assert!(
                delete_assets(&dir, &[bad.to_owned()]).is_err(),
                "{bad:?} must be refused"
            );
        }
        assert!(dir.join("assets").join("orphan.png").exists());
        assert_eq!(delete_assets(&dir, &["orphan.png".to_owned()])?, 1);
        assert!(!dir.join("assets").join("orphan.png").exists());
        assert!(dir.join("assets").join("used.png").is_file());
        assert!(dir.join("assets").join("shared.png").is_file());
        Ok(())
    }

    #[test]
    fn unused_assets_matches_case_insensitively_and_percent_encoded() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("book");
        fs::create_dir_all(dir.join("assets"))?;
        for name in ["hero.png", "fig 1.png", "图.png", "orphan.png"] {
            fs::write(dir.join("assets").join(name), PNG)?;
        }
        let bodies = vec![
            "![](assets/Hero.PNG)\n![](assets/fig%201.png)\n![](assets/%E5%9B%BE.png)".to_owned(),
        ];
        assert_eq!(unused_assets(&dir, &bodies)?, vec!["orphan.png".to_owned()]);
        Ok(())
    }

    #[test]
    fn unused_and_delete_assets_refuse_junction_escape() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("book");
        let outside = root.path().join("outside");
        fs::create_dir_all(&dir)?;
        fs::create_dir_all(&outside)?;
        fs::write(outside.join("secret.png"), PNG)?;

        let assets_junction = dir.join("assets");
        let status = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&assets_junction)
            .arg(&outside)
            .status()?;
        if status.success() {
            assert!(unused_assets(&dir, &[]).is_err());
            assert!(delete_assets(&dir, &["secret.png".to_owned()]).is_err());
            assert!(outside.join("secret.png").is_file());
        }
        Ok(())
    }

    #[test]
    fn rewrite_asset_references_never_chains_colliding_renames() {
        let renames = vec![
            ("a.png".to_owned(), "a-2.png".to_owned()),
            ("a-2.png".to_owned(), "a-3.png".to_owned()),
        ];
        let body = "first ![](assets/a.png) second ![](assets/a-2.png) keep ![](assets/b.png)";
        let rewritten = rewrite_asset_references(body, &renames).expect("body should change");
        assert_eq!(
            rewritten,
            "first ![](assets/a-2.png) second ![](assets/a-3.png) keep ![](assets/b.png)"
        );
    }
}
