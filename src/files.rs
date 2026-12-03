use crate::{
    chunks, format,
    language::tr,
    storage,
    text::{Encoding, Text},
    tracking::{self, TrackedFiles},
};
use rusqlite::{params, Connection, OptionalExtension};
use std::{
    borrow::Cow,
    error::Error,
    fs::{self, File},
    io::{self, Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

pub type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

pub struct OpenedFile {
    pub id: i64,
    pub refreshed: bool,
}

pub fn open_disk_file(
    db: &mut Connection,
    tracked: &mut TrackedFiles,
    path: &Path,
) -> Result<OpenedFile> {
    format::ensure_supported_extension(path)?;
    let path = dunce::canonicalize(path)?;
    tracked.resolve_all(db)?;
    let mut file = File::open(&path)?;
    let mut raw = Vec::new();
    file.read_to_end(&mut raw)?;
    let existing: Option<(i64, bool, Vec<u8>)> = db
        .query_row(
            "SELECT id,pending,baseline FROM documents WHERE path=?1",
            [path.to_string_lossy()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let tx = db.transaction()?;
    let (id, refreshed) = match existing {
        Some((id, false, baseline)) if baseline != raw => {
            let text = Text::read(&raw)?;
            crate::archive::checkpoint(&tx, id, false)?;
            tx.execute("UPDATE documents SET body=?2,baseline=?3,encoding=?4,modified=unixepoch() WHERE id=?1",
                params![id, text.body, raw, text.encoding.as_str()])?;
            tx.execute("DELETE FROM stage_receipts WHERE doc_id=?1", [id])?;
            (id, true)
        }
        Some((id, _, _)) => (id, false),
        None => {
            let text = Text::read(&raw)?;
            tx.execute("INSERT INTO documents(path,baseline,encoding,body,modified) VALUES(?1,?2,?3,?4,unixepoch())",
                params![path.to_string_lossy(), raw, text.encoding.as_str(), text.body])?;
            (tx.last_insert_rowid(), false)
        }
    };
    tx.commit()?;
    // Keep the existing identity for pending edits if another file occupies the old path.
    if !existing_pending(db, id)? {
        tracked.track_file(id, &path, file)?;
    } else {
        tracked.track(db, id)?;
    }
    Ok(OpenedFile { id, refreshed })
}

fn existing_pending(db: &Connection, id: i64) -> rusqlite::Result<bool> {
    db.query_row("SELECT pending FROM documents WHERE id=?1", [id], |r| {
        r.get(0)
    })
}

fn check_owner(db: &Connection, path: &Path, id: Option<i64>) -> Result<()> {
    let owner: Option<i64> = db
        .query_row(
            "SELECT id FROM documents WHERE path=?1",
            [path.to_string_lossy()],
            |row| row.get(0),
        )
        .optional()?;
    if owner.is_some() && owner != id {
        return Err(tr(
            "此路径已关联另一篇文档。",
            "Another document already uses this path.",
        )
        .into());
    }
    Ok(())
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
    chunks::consolidate(&tx, id, body)?;
    tx.execute(
        "UPDATE documents SET path=?2,baseline=?3,encoding=?4,pending=0 WHERE id=?1",
        params![id, path.to_string_lossy(), bytes, encoding.as_str()],
    )?;
    tx.commit()?;
    Ok(())
}

fn same_path(first: &Path, second: &Path) -> bool {
    first.to_string_lossy().to_lowercase() == second.to_string_lossy().to_lowercase()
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
    write_document(db, tracked, id, destination, false)
}

pub fn convert_to_utf8(
    db: &mut Connection,
    tracked: &mut TrackedFiles,
    id: i64,
) -> Result<storage::DocumentSummary> {
    write_document(db, tracked, id, None, true)
}

fn write_document(
    db: &mut Connection,
    tracked: &mut TrackedFiles,
    id: i64,
    destination: Option<&Path>,
    convert: bool,
) -> Result<storage::DocumentSummary> {
    let destination = destination.map(canonical_destination).transpose()?;
    let linked = if destination.is_some() {
        tracked.resolve(db, id)?
    } else {
        tracked.save_path(db, id)?
    };
    let summary = storage::document_summary(db, id)?;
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
    check_owner(db, target, Some(id))?;
    let base: Option<Vec<u8>> =
        db.query_row("SELECT baseline FROM documents WHERE id=?1", [id], |r| {
            r.get(0)
        })?;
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
                && !base.starts_with(b"\xef\xbb\xbf")
                && !base.contains(&b'\r')
                && std::str::from_utf8(base).is_ok() =>
        {
            (Cow::Borrowed(body.as_bytes()), Encoding::Utf8)
        }
        Some(base) => {
            let text = Text::read(base)?;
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

    if same_link {
        let baseline = base.as_deref().expect("linked document has a baseline");
        let temp = stage(target, &bytes)?;
        // Allow replacement by this process while preventing in-place writes during validation.
        let mut original = File::options().read(true).share_mode(1 | 4).open(target)?;
        let mut disk = Vec::new();
        original.read_to_end(&mut disk)?;
        if tracked
            .save_path(db, id)?
            .as_deref()
            .is_some_and(|path| !same_path(path, target))
        {
            return Err(io::Error::from(io::ErrorKind::Interrupted).into());
        }
        if disk != baseline && disk != bytes.as_ref() {
            return Err(external_change());
        }
        if disk == bytes.as_ref() {
            bind(db, id, target, &bytes, &body, encoding)?;
        } else {
            let staged_path = temp.into_temp_path();
            let new_identity = tracking::metadata_handle(&staged_path)?;
            let backup_dir = tempfile::tempdir_in(parent(target)?)?;
            let backup = backup_dir.path().join("original");
            let replacement = winsafe::ReplaceFile(
                &target.to_string_lossy(),
                &staged_path.to_string_lossy(),
                Some(&backup.to_string_lossy()),
                Default::default(),
            );
            drop(original);
            if let Err(error) = replacement {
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
                    return Err(external_change());
                }
                bind(db, id, target, &bytes, &body, encoding)
            })();
            if let Err(error) = commit {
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

fn external_change() -> Box<dyn Error + Send + Sync> {
    tr(
        "原文件已被其他程序修改，恢复稿已保留。请另存为。",
        "Another application changed the file. Your recovery copy is kept. Use Save as.",
    )
    .into()
}

fn rollback_replacement(
    error: Box<dyn Error + Send + Sync>,
    target: &Path,
    backup: &Path,
    backup_dir: tempfile::TempDir,
) -> Box<dyn Error + Send + Sync> {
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
    error: Box<dyn Error + Send + Sync>,
    recovery: std::result::Result<(), E>,
) -> Result<()> {
    match recovery {
        Ok(()) => Err(error),
        Err(rollback) => Err(format!("{error} · Rollback failed: {rollback}").into()),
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
    check_owner(db, &target, None)?;
    let tx = db.transaction()?;
    tx.execute(
        "INSERT INTO documents(path,baseline,body,modified) VALUES(?1,x'','',unixepoch())",
        [target.to_string_lossy()],
    )?;
    let id = tx.last_insert_rowid();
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
    let new_name = format::validate_filename(new_name, format::default_extension())?;
    let target = parent(&source)?.join(new_name);
    if source == target {
        return Ok(storage::document_summary(db, id)?);
    }
    check_owner(db, &target, Some(id))?;
    let tx = db.transaction()?;
    tx.execute(
        "UPDATE documents SET path=?2,modified=unixepoch() WHERE id=?1",
        params![id, target.to_string_lossy()],
    )?;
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

pub fn delete_document_permanently(
    db: &mut Connection,
    tracked: &mut TrackedFiles,
    id: i64,
    expected_path: &Path,
) -> Result<()> {
    let path = tracked
        .save_path(db, id)?
        .ok_or("Only a linked file can be permanently deleted here")?;
    if path != expected_path {
        return Err(tr(
            "文件路径已变化，请重新核对后再删除。",
            "The file path changed. Confirm its current location before deleting.",
        )
        .into());
    }
    let tx = db.transaction()?;
    tx.execute(
        "UPDATE windows SET active_doc=(SELECT doc_id FROM window_tabs
        WHERE window_id=windows.id AND doc_id<>?1 ORDER BY position LIMIT 1) WHERE active_doc=?1",
        [id],
    )?;
    tx.execute("DELETE FROM documents WHERE id=?1", [id])?;
    {
        let temporary = tempfile::tempdir_in(parent(&path)?)?;
        let parked = temporary.path().join("deleting");
        winsafe::MoveFile(&path.to_string_lossy(), &parked.to_string_lossy())?;
        if let Err(error) = tx.commit() {
            let restore = winsafe::MoveFile(&parked.to_string_lossy(), &path.to_string_lossy());
            if restore.is_err() {
                // Preserve the only copy if Windows rejects the rollback.
                let _ = temporary.keep();
            }
            return rollback(error.into(), restore);
        }
        temporary.close()?;
    }
    tracked.untrack(id);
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
        let library = Library::open(root.path(), root.path(), false)?;
        let path = root.path().join("稿件.txt");
        fs::write(&path, GB)?;
        library.access(|Session { db, tracked }| {
            let id = open_disk_file(db, tracked, &path)?.id;
            library.stage(
                db,
                &StageDocument {
                    doc_id: id,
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
        let library = Library::open(root.path(), root.path(), false)?;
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

    #[test]
    fn creates_empty_file_and_requires_destination_for_scratch() -> Result<()> {
        let root = tempfile::tempdir()?;
        let library = Library::open(root.path(), root.path(), false)?;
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
        let library = Library::open(root.path(), root.path(), false)?;
        let path = root.path().join("disk.txt");
        fs::write(&path, "original")?;
        library.access(|Session { db, tracked }| {
            let id = open_disk_file(db, tracked, &path)?.id;
            fs::write(&path, "refresh")?;
            let reopened = open_disk_file(db, tracked, &path)?;
            assert_eq!(reopened.id, id);
            assert!(reopened.refreshed);
            assert_eq!(chunks::read_body(db, id)?, "refresh");
            library.stage(
                db,
                &StageDocument {
                    doc_id: id,
                    base_version: 0,
                    token: "edit".into(),
                    utf16_length: 7,
                    edits: vec![Edit {
                        from: 0,
                        to: 7,
                        insert: "local".into(),
                    }],
                    place: Place::default(),
                },
            )?;
            fs::write(&path, "external")?;
            assert!(!open_disk_file(db, tracked, &path)?.refreshed);
            assert!(publish(db, tracked, id, None).is_err());
            assert!(convert_to_utf8(db, tracked, id).is_err());
            assert_eq!(fs::read(&path)?, b"external");
            assert_eq!(chunks::read_body(db, id)?, "local");
            Ok(())
        })
    }
}
