//! 记录活动稿件的卷号和文件 ID。按需短暂打开句柄，让资源管理器仍能移动整个父目录。
use crate::{files::Result, language::tr};
use rusqlite::{params, Connection, OptionalExtension};
use std::{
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
pub struct ActiveFile(Option<Tracked>);

struct Tracked {
    id: i64,
    linked: PathBuf,
    physical: Option<PathBuf>,
    key: FileIdInfo,
    single_link: bool,
}

impl ActiveFile {
    /// 文件操作都在同一把锁内；切稿后只记录新稿的身份。
    pub fn select(&mut self, db: &Connection) -> Result<()> {
        let link = db
            .query_row(
                "SELECT note,path FROM desk JOIN links USING(note) WHERE slot=1",
                [],
                |r| Ok((r.get::<_, i64>(0)?, PathBuf::from(r.get::<_, String>(1)?))),
            )
            .optional()?;
        let Some((id, path)) = link else {
            self.0 = None;
            return Ok(());
        };
        if !self
            .0
            .as_ref()
            .is_some_and(|t| t.id == id && t.linked == path)
        {
            // 离线稿仍可从 SQLite 恢复；原路径可访问后再建立跟踪。
            self.0 = metadata_handle(&path)
                .ok()
                .and_then(|f| Tracked::new(id, &path, f).ok());
        }
        Ok(())
    }

    pub fn published(&mut self, db: &Connection, id: i64, path: &Path, file: File) -> Result<()> {
        if db.query_row("SELECT note=?1 FROM desk WHERE slot=1", [id], |r| r.get(0))? {
            // 原子替换会生成新的文件标识，接管实际发布的文件，避免按旧名字误认其他文件。
            self.0 = Tracked::new(id, path, file).ok();
        }
        Ok(())
    }

    pub fn following(&self, id: i64) -> bool {
        self.0.as_ref().is_some_and(|t| t.id == id)
    }

    pub fn before_open(&mut self, db: &Connection) -> Result<()> {
        if let Some(t) = &self.0 {
            self.resolve(db, t.id)?;
        }
        Ok(())
    }

    pub fn resolve(&mut self, db: &Connection, id: i64) -> Result<Option<PathBuf>> {
        let Some(t) = self.0.as_mut().filter(|t| t.id == id) else {
            return Ok(None);
        };
        // 普通输入只查原路径。原名失效或被另一文件占用，才向卷按文件 ID 查询。
        let file = metadata_handle(&t.linked).ok().filter(|f| t.matches(f));
        let candidate = match file {
            Some(file) => {
                let physical = final_path(file);
                if physical == t.physical || physical.is_none() {
                    return Ok(Some(t.linked.clone()));
                }
                physical
            }
            None => t.by_id().and_then(final_path),
        };
        let candidate = candidate.filter(|p| {
            p.extension().is_some_and(|e| e.eq_ignore_ascii_case("txt"))
                && !p
                    .components()
                    .any(|c| c.as_os_str().eq_ignore_ascii_case("$Recycle.Bin"))
                && metadata_handle(p).is_ok_and(|f| t.matches(&f))
        });
        let Some(path) = candidate else {
            return Ok(None);
        };
        // 只更新路径，不接受磁盘内容为新基线，也不接管另一本稿件的路径。
        let changed = db.execute(
            "UPDATE links SET path=?1 WHERE note=?2 AND path=?3
            AND NOT EXISTS(SELECT 1 FROM links WHERE path=?1 AND note<>?2)",
            params![path.to_string_lossy(), id, t.linked.to_string_lossy()],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        t.physical = Some(path.clone());
        t.linked = path.clone();
        Ok(Some(path))
    }

    pub fn save_path(&mut self, db: &Connection, id: i64) -> Result<Option<PathBuf>> {
        let path = self.resolve(db, id)?;
        if self.following(id) && path.is_none() {
            return Err(tr("原 TXT 已删除或暂时无法确认其位置，恢复稿已保留。","The original TXT was deleted or cannot currently be located. Your recovery copy is kept.").into());
        }
        Ok(path)
    }
}

impl Tracked {
    fn new(id: i64, path: &Path, file: File) -> io::Result<Self> {
        let key = identity(&file)?;
        if key.file_id() == [0; 16] {
            return Err(io::ErrorKind::Unsupported.into());
        }
        Ok(Self {
            id,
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
