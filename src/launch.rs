//! Save shell requests until the editor is ready and has flushed its current draft.
use crate::{
    files,
    language::tr,
    storage::{self, Desk, Library},
};
use std::{
    collections::VecDeque,
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tauri::State;

#[derive(Default)]
pub struct Launch {
    pub workspace: Option<PathBuf>,
    pub background: bool,
    pub files: VecDeque<PathBuf>,
}

impl Launch {
    pub fn parse(args: impl Iterator<Item = OsString>, cwd: &Path) -> io::Result<Self> {
        let mut command = Self::default();
        let mut args = args;
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--workspace") if command.workspace.is_none() => {
                    let path = args.next().ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidInput, "--workspace DIRECTORY")
                    })?;
                    command.workspace = Some(std::path::absolute(cwd.join(path))?);
                }
                Some("--background") => command.background = true,
                _ => {
                    let path = cwd.join(arg);
                    if !path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
                    {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            format!("Expected .txt / 请选择 TXT: {}", path.display()),
                        ));
                    }
                    command.files.push_back(std::path::absolute(path)?);
                }
            }
        }
        Ok(command)
    }
}

#[derive(Default, Clone)]
pub struct OpenQueue(pub Arc<Mutex<VecDeque<PathBuf>>>);

#[derive(serde::Serialize)]
pub struct ShellBatch {
    pub desk: Option<Desk>,
    pub errors: Vec<String>,
}

impl OpenQueue {
    pub fn open_files(
        &self,
        db: &mut rusqlite::Connection,
        active: &mut crate::tracking::ActiveFile,
    ) -> files::Result<ShellBatch> {
        let paths = std::mem::take(&mut *self.0.lock().expect("open queue poisoned"));
        let mut opened = false;
        let mut errors = Vec::new();
        for path in paths {
            match files::import(db, active, &path, true) {
                Ok(_) => opened = true,
                Err(e) => errors.push(format!(
                    "{} {}: {e}",
                    tr("无法打开", "Could not open"),
                    path.display()
                )),
            }
        }
        // 各文件独立导入。只在末尾读取最后成功稿件的正文并跨 IPC 发送一次。
        let desk = opened.then(|| storage::desk(db)).transpose()?;
        Ok(ShellBatch { desk, errors })
    }
}

#[tauri::command]
pub fn has_shell_files(queue: State<'_, OpenQueue>) -> bool {
    !queue.0.lock().expect("open queue poisoned").is_empty()
}

#[tauri::command]
pub async fn open_shell_files(
    queue: State<'_, OpenQueue>,
    state: State<'_, Library>,
) -> Result<ShellBatch, String> {
    let queue = queue.inner().clone();
    state
        .with_files(move |db, active| queue.open_files(db, active))
        .await
}
