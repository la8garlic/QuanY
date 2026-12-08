//! 记录活动稿件的卷号和文件 ID。按需短暂打开句柄，让资源管理器仍能移动整个父目录。
use crate::{error::Result, format, language::tr};
use rusqlite::Connection;
use std::{
    collections::HashMap,
    fs::File,
    io,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
use windows_namespace_request_sys::{
    FileIdInfo, FileIdentifier, OpenFileByIdentifier, QueryFileIdInfo,
    QueryFileInformationByHandle, QueryFinalPath,
};

pub(crate) fn metadata_handle(path: &Path) -> io::Result<File> {
    File::options().access_mode(0).open(path)
}

fn identity(file: &File) -> io::Result<FileIdInfo> {
    QueryFileIdInfo::new(file.try_clone()?)
        .perform()
        .map_err(io::Error::other)
}

fn final_path(file: File) -> Option<PathBuf> {
    let name = QueryFinalPath::new(file).perform().ok()?.to_os_string();
    Some(dunce::simplified(Path::new(&name)).to_owned())
}

#[derive(Default)]
pub struct TrackedFiles(HashMap<i64, Tracked>);

struct Tracked {
    linked: PathBuf,
    physical: Option<PathBuf>,
    key: FileIdInfo,
    single_link: bool,
}

impl TrackedFiles {
    pub fn track(&mut self, db: &Connection, id: i64) -> Result<()> {
        if self.0.contains_key(&id) {
            return Ok(());
        }
        if let Some(path) = linked_path(db, id)? {
            match metadata_handle(&path) {
                Ok(file) => self.track_file(id, &path, file)?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    /// Best-effort tracking used during startup/session/history restore so an offline SMB share,
    /// unready removable drive, or permission error logs a warning and leaves the document
    /// untracked instead of aborting restore.
    pub fn track_best_effort(&mut self, db: &Connection, id: i64) -> Result<()> {
        if self.0.contains_key(&id) {
            return Ok(());
        }
        let Some(path) = linked_path(db, id)? else {
            return Ok(());
        };
        match metadata_handle(&path) {
            Ok(file) => {
                if let Err(error) = self.track_file(id, &path, file) {
                    eprintln!(
                        "Warning: could not track {} for document {id}: {error}",
                        path.display()
                    );
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => eprintln!(
                "Warning: could not open metadata for {} (document {id}): {error}",
                path.display()
            ),
        }
        Ok(())
    }

    pub fn track_file(&mut self, id: i64, path: &Path, file: File) -> Result<()> {
        match Tracked::new(path, file) {
            Ok(tracked) => {
                self.0.insert(id, tracked);
            }
            // Some volumes do not expose a usable file ID; writes still compare raw bytes.
            Err(error) if error.kind() == io::ErrorKind::Unsupported => self.untrack(id),
            Err(error) => return Err(error.into()),
        }
        Ok(())
    }

    pub fn untrack(&mut self, id: i64) {
        self.0.remove(&id);
    }

    pub fn resolve(&mut self, db: &Connection, id: i64) -> Result<Option<PathBuf>> {
        let Some(tracked) = self.0.get_mut(&id) else {
            return linked_path(db, id);
        };
        let at_link = metadata_handle(&tracked.linked)
            .ok()
            .filter(|file| tracked.matches(file));
        let candidate = match at_link {
            Some(file) => {
                let physical = final_path(file);
                if physical == tracked.physical || physical.is_none() {
                    return Ok(Some(tracked.linked.clone()));
                }
                physical
            }
            None => tracked.by_id().and_then(final_path),
        };
        let candidate = candidate.filter(|path| {
            format::is_supported_path(path)
                && !path
                    .components()
                    .any(|c| c.as_os_str().eq_ignore_ascii_case("$Recycle.Bin"))
                && metadata_handle(path)
                    .is_ok_and(|file| tracked.matches(&file) && single_link(&file))
        });
        let Some(path) = candidate else {
            let fallback = {
                let linked = &tracked.linked;
                std::fs::symlink_metadata(linked).ok().and_then(|meta| {
                    let disallowed =
                        crate::folders::is_disallowed_reparse_point_with_meta(linked, &meta)
                            .unwrap_or(true);
                    (!disallowed && meta.is_file() && format::is_supported_path(linked))
                        .then(|| linked.clone())
                })
            };
            if let Some(live_path) = fallback {
                if let Ok(file) = metadata_handle(&live_path) {
                    self.track_file(id, &live_path, file)?;
                    return Ok(Some(live_path));
                }
            }
            return Ok(None);
        };
        let changed = crate::db::documents::relink_tracked_path(db, id, &path, &tracked.linked)?;
        if changed == 0 {
            return Ok(None);
        }
        tracked.physical = Some(path.clone());
        tracked.linked = path.clone();
        Ok(Some(path))
    }

    pub fn resolve_all(&mut self, db: &Connection) -> Result<()> {
        for id in self.0.keys().copied().collect::<Vec<_>>() {
            self.resolve(db, id)?;
        }
        Ok(())
    }

    pub fn save_path(&mut self, db: &Connection, id: i64) -> Result<Option<PathBuf>> {
        let path = self.resolve(db, id)?;
        if self.0.contains_key(&id) && path.is_none() {
            return Err(tr(
                "原文件已删除或暂时无法确认其位置，恢复稿已保留。",
                "The original file was deleted or cannot currently be located. Your recovery copy is kept.",
            ).into());
        }
        Ok(path)
    }
}

fn linked_path(db: &Connection, id: i64) -> Result<Option<PathBuf>> {
    Ok(db
        .query_row("SELECT path FROM documents WHERE id=?1", [id], |row| {
            row.get::<_, Option<String>>(0)
        })?
        .map(PathBuf::from))
}

impl Tracked {
    fn new(path: &Path, file: File) -> io::Result<Self> {
        let key = identity(&file)?;
        if key.file_id() == [0; 16] {
            return Err(io::ErrorKind::Unsupported.into());
        }
        Ok(Self {
            linked: path.to_owned(),
            single_link: single_link(&file),
            physical: final_path(file),
            key,
        })
    }

    fn matches(&self, file: &File) -> bool {
        identity(file).is_ok_and(|key| key == self.key)
    }

    fn by_id(&self) -> Option<File> {
        // OpenFileById 只需要同卷提示句柄。即使旧父目录已改名，也可借用仍存在的祖先。
        if !self.single_link {
            return None;
        }
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const SHARE_READ_WRITE_DELETE: u32 = 7;
        let path = self.physical.as_deref().unwrap_or(&self.linked);
        let hint = path.ancestors().skip(1).find_map(|ancestor| {
            File::options()
                .access_mode(0)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(ancestor)
                .ok()
        })?;
        let id = self.key.file_id();
        let request = |hint, id| {
            OpenFileByIdentifier::new(hint, id)
                .with_share_mode(SHARE_READ_WRITE_DELETE)
                .perform()
                .ok()
                .map(File::from)
        };
        let found =
            request(hint.try_clone().ok()?, FileIdentifier::ExtendedFileId(id)).or_else(|| {
                // 某些 NTFS 驱动只接受传统的 64 位引用，ReFS 的 128 位引用不能截断。
                if id[8..] != [0; 8] {
                    return None;
                }
                let short =
                    u64::from_le_bytes(id[..8].try_into().expect("eight-byte file reference"));
                request(hint, FileIdentifier::FileId(short))
            })?;
        (self.matches(&found) && single_link(&found)).then_some(found)
    }
}

// 一个文件可有多个硬链接，按 ID 得到的名字无法区分用户移动的是哪一个入口。
fn single_link(file: &File) -> bool {
    file.try_clone()
        .ok()
        .and_then(|f| QueryFileInformationByHandle::new(f).perform().ok())
        .is_some_and(|info| info.nNumberOfLinks == 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        files,
        storage::{Library, Session},
    };
    use std::fs;

    #[test]
    fn follows_independent_file_ids_when_old_name_is_reused() -> Result<()> {
        let root = tempfile::tempdir()?;
        let library = Library::open(root.path(), root.path(), false)?;
        let first = root.path().join("first.txt");
        let moved = root.path().join("moved.txt");
        let second = root.path().join("second.txt");
        fs::write(&first, "first")?;
        fs::write(&second, "second")?;
        library.access(|Session { db, tracked }| {
            let a = files::open_disk_file(db, tracked, &first)?.id;
            let b = files::open_disk_file(db, tracked, &second)?.id;
            fs::rename(&first, &moved)?;
            fs::write(&first, "new file")?;
            tracked.resolve_all(db)?;
            assert_eq!(
                tracked.save_path(db, a)?,
                Some(dunce::canonicalize(&moved)?)
            );
            assert_eq!(
                tracked.save_path(db, b)?,
                Some(dunce::canonicalize(&second)?)
            );
            let replacement = files::open_disk_file(db, tracked, &first)?.id;
            assert_ne!(replacement, a);
            assert_eq!(crate::chunks::read_body(db, replacement)?, "new file");
            Ok(())
        })
    }

    #[test]
    fn atomic_replace_falls_back_to_live_path_and_preserves_conflict_detection() -> Result<()> {
        let root = tempfile::tempdir()?;
        let library = Library::open(root.path(), root.path(), false)?;
        let path = root.path().join("manuscript.txt");
        let tmp = root.path().join("manuscript.tmp");
        fs::write(&path, "original")?;
        library.access(|Session { db, tracked }| {
            let id = files::open_disk_file(db, tracked, &path)?.id;
            crate::storage::replace_content(db, id, "unsaved local")?;

            // Atomically replace `manuscript.txt` with a new file (different File ID, old deleted).
            fs::write(&tmp, "external replacement")?;
            fs::rename(&tmp, &path)?;

            let expected = dunce::canonicalize(&path)?;
            assert_eq!(tracked.resolve(db, id)?, Some(expected.clone()));
            assert_eq!(tracked.save_path(db, id)?, Some(expected));

            assert!(matches!(
                files::check_disk(db, tracked, id, false)?,
                files::DiskCheck::Conflict(conflict) if !conflict.missing
            ));
            Ok(())
        })
    }

    #[test]
    fn track_best_effort_leaves_inaccessible_path_untracked_without_failing() -> Result<()> {
        let root = tempfile::tempdir()?;
        let library = Library::open(root.path(), root.path(), false)?;
        library.access(|Session { db, tracked }| {
            // An illegal Win32 filename causes `CreateFileW` to fail with `ERROR_INVALID_NAME`
            // (non-`NotFound`) instantaneously without touching the network.
            let bad_path = root.path().join("bad|name.txt");
            let id = crate::db::documents::insert_empty_linked(db, &bad_path)?;
            assert!(tracked.track(db, id).is_err());
            tracked.track_best_effort(db, id)?;
            assert!(!tracked.0.contains_key(&id));
            assert_eq!(tracked.resolve(db, id)?, Some(bad_path));
            Ok(())
        })
    }
}
